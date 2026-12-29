import { useState } from 'react';
import { Link, useLocation } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { useText } from '../../i18n/core';
import { SignedOutOnly, useAuthForm } from './Form';
import { mailText } from './mailText';
import { AuthFrame, PasswordInput } from './Frame';
import { emailIn, isAddress } from './rules';
import { securityText } from './securityText';
import { session, useAccount } from './session';
import { accountText } from './text';

export function SignIn() {
  const text = useText(accountText);
  const security = useText(securityText);
  const mail = useText(mailText);
  const { note, asked } = useAccount();
  const { state } = useLocation();
  const [email, setEmail] = useState(() => emailIn(state) || (asked ?? ''));
  const [password, setPassword] = useState('');
  const form = useAuthForm({
    check: () => ({
      email: !email.trim() ? text.emailRequired : !isAddress(email) ? text.emailNoAt : undefined,
      password: password ? undefined : text.passwordRequired,
    }),
    send: () => session.signIn('login', { email: email.trim(), password }),
    // One text for an unknown email and a wrong password.
    refusal: (status) =>
      status === 401
        ? { title: text.wrong, body: text.wrongBody }
        : status === 429
          ? { title: text.limited, body: text.limitedBody }
          : { title: text.unavailable, body: text.unavailableBody },
  });
  return (
    <SignedOutOnly busy={form.busy}>
      <AuthFrame title={text.signIn} lead={text.signInLead}>
        <form noValidate onSubmit={(event) => void form.submit(event)} className="flex max-w-md flex-col gap-4">
          {note === 'passwordUnanswered' && (
            <div role="alert">
              <Banner tone="warning" title={security.maybeChanged}>
                {security.maybeChangedBody}
              </Banner>
            </div>
          )}
          {note === 'registerUnanswered' && (
            <div role="alert">
              <Banner tone="warning" title={text.maybeRegistered}>
                {text.maybeRegisteredBody}
              </Banner>
            </div>
          )}
          {form.alert}
          <Input id="email" name="email" type="email" autoComplete="username" required label={text.email} value={email} error={form.errors.email} onChange={(e) => setEmail(e.target.value)} />
          <PasswordInput id="password" name="password" autoComplete="current-password" required label={text.password} value={password} error={form.errors.password} onChange={(e) => setPassword(e.target.value)} />
          <Link to="/forgot" className="focus-ring inline-flex min-h-11 items-center self-start rounded-sm type-small font-semibold underline">
            {mail.forgot}
          </Link>
          <Button type="submit" loading={form.busy}>
            {text.signIn}
          </Button>
        </form>
        <p className="type-body">
          {text.noAccount}{' '}
          <Link to="/register" state={state} className="focus-ring rounded-sm font-semibold underline">
            {text.register}
          </Link>
        </p>
      </AuthFrame>
    </SignedOutOnly>
  );
}
