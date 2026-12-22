import { Navigate, useLocation } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { NotFound, StateView } from '../../app/StateView';
import { useText } from '../../i18n/core';
import { useAsync } from '../../lib/useAsync';
import { loadProfile } from './profile';
import { session, useAccount } from './session';
import { SignOutButton, useSignOut } from './SignOut';
import { accountText } from './text';

/** The frame the account pages live in; for now it says who is signed in. */
export function Account() {
  const text = useText(accountText);
  const { status, userId } = useAccount();
  const { pathname, search } = useLocation();
  if (status === 'off') return <NotFound />;
  if (status === 'checking') return <Skeleton className="h-64 w-full" label={text.checking} />;
  if (status === 'signedOut') return <Navigate to="/signin" replace state={{ from: pathname + search }} />;
  if (status === 'unreachable') {
    return (
      <Banner tone="danger" title={text.down} action={<Button variant="secondary" onClick={() => void session.retry()}>{text.retry}</Button>}>
        {text.downBody}
      </Banner>
    );
  }
  return <Signed key={userId} />;
}

function Signed() {
  const text = useText(accountText);
  const profile = useAsync(loadProfile, []);
  const signOut = useSignOut();
  return (
    <div className="flex flex-col items-start gap-6 py-4">
      <h1 className="type-display-xl">{text.accountTitle}</h1>
      <StateView state={profile} reload={profile.reload} skeleton={<Skeleton className="h-6 w-64" label={text.checking} />}>
        {({ email, firstName, lastName }) => (
          <div className="flex flex-col gap-1">
            {(firstName || lastName) && <p className="type-heading">{[firstName, lastName].filter(Boolean).join(' ')}</p>}
            <p className="text-muted">{email ? text.signedInAs(email) : text.guest}</p>
          </div>
        )}
      </StateView>
      <SignOutButton {...signOut} />
    </div>
  );
}
