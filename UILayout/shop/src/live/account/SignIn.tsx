import { useEffect, useRef, useState } from 'react';
import { Link, useLocation } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { useText } from '../../i18n/core';
import { SignedOutOnly, useAuthForm } from './Form';
import { mailText } from './mailText';
import { AuthFrame, PasswordInput } from './Frame';
import { askWith } from './api';
import { GuestQuestion, leftBehind, useGuestLoss } from './GuestQuestion';
import { emailIn, isAddress, returnPath } from './rules';
import { securityText } from './securityText';
import { session, useAccount } from './session';
import type { Login, Stake } from './session';
import { accountText } from './text';
import { useMe } from './useMe';

/** For a visitor, and for a signed-in guest, who is first told what does not go with them. */
export function SignIn() {
  const text = useText(accountText);
  const security = useText(securityText);
  const mail = useText(mailText);
  const { status, userId, sid, note, asked, guestsCannotRegister } = useAccount();
  const me = useMe(userId, status === 'signedIn');
  const guest = status === 'signedIn' && me.status === 'ready' && me.data.guest;
  const read = useGuestLoss(userId, guest);
  /** What the last try found that was not there when the page opened. */
  const [found, setFound] = useState<{ visit: string; loss: Stake }>();
  /** The session the guest agreed to leave. */
  const [agreed, setAgreed] = useState<string>();
  const visit = `${userId} ${sid}`;
  const loss = found?.visit === visit ? found.loss : read;
  const leavesGuest = useRef(false);
  useEffect(() => {
    if (agreed !== undefined) document.getElementById('email')?.focus();
  }, [agreed]);
  const { state } = useLocation();
  const [email, setEmail] = useState(() => emailIn(state) || (asked ?? ''));
  const [password, setPassword] = useState('');
  const form = useAuthForm<Exclude<Login, number>>({
    check: () => ({
      email: !email.trim() ? text.emailRequired : !isAddress(email) ? text.emailNoAt : undefined,
      password: password ? undefined : text.passwordRequired,
    }),
    send: async () => {
      if (guest) leavesGuest.current = true;
      const answer = await session.login({ email: email.trim(), password }, agreed === visit ? undefined : (access) => leftBehind(askWith(access)));
      if (answer === 'some' || answer === 'unread') setFound({ visit, loss: answer });
      return answer;
    },
    // The order of the guest does not open in the account; one the guest was not shown may be the account's.
    landing: (asked) => {
      const { notTheGuests } = (asked ?? {}) as { notTheGuests?: unknown };
      return leavesGuest.current && notTheGuests !== true && returnPath(asked).startsWith('/orders/') ? '/account/orders' : returnPath(asked);
    },
    // One text for an unknown email and a wrong password.
    refusal: (answer) => {
      if (answer === 'some' || answer === 'unread') return undefined;
      // Once the guest found here has agreed, the page has said enough.
      if (answer === 'changed') return agreed === visit ? undefined : { title: text.unavailable, body: text.switchChangedBody };
      if (answer === 'kept') return { title: text.unavailable, body: text.switchKeptBody };
      if (answer === 'gone') return { title: text.unavailable, body: text.switchGoneBody };
      if (answer === 'unsure') return { title: text.unavailable, body: text.switchUnsureBody };
      if (answer === 401) return { title: text.wrong, body: guest ? text.wrongGuestBody : text.wrongBody };
      if (answer === 429) return { title: text.limited, body: text.limitedBody };
      return { title: text.unavailable, body: text.unavailableBody };
    },
  });
  if (guest && !form.busy && agreed !== visit && loss !== 'none') return <GuestQuestion loss={loss} agree={() => setAgreed(visit)} />;
  return (
    <SignedOutOnly busy={form.busy} me={me}>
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
        {!(guest && guestsCannotRegister) && (
          <p className="type-body">
            {text.noAccount}{' '}
            <Link to="/register" state={state} className="focus-ring rounded-sm font-semibold underline">
              {text.register}
            </Link>
          </p>
        )}
      </AuthFrame>
    </SignedOutOnly>
  );
}
