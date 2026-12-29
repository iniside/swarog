import { useEffect } from 'react';
import { Link, useLocation } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { useText } from '../../i18n/core';
import { wayBack } from './rules';
import { session, useAccount } from './session';
import { SignOutButton, useSignOut } from './SignOut';
import { accountText } from './text';

const link = 'focus-ring inline-flex min-h-11 items-center rounded-sm type-small font-semibold hover:text-accent';

export function HeaderAccount() {
  const text = useText(accountText);
  const { status } = useAccount();
  const location = useLocation();
  const signOut = useSignOut();
  useEffect(() => session.start(), []);

  if (status === 'signedOut') {
    return (
      <Link to="/signin" state={wayBack(location)} className={link}>
        {text.signIn}
      </Link>
    );
  }
  if (status === 'signedIn') {
    return (
      <div className="flex flex-wrap items-center gap-3">
        <Link to="/account" className={link}>
          {text.account}
        </Link>
        <SignOutButton {...signOut} />
      </div>
    );
  }
  if (status === 'unreachable') {
    return (
      <div className="flex flex-wrap items-center gap-2">
        <span className="type-caption text-muted">{text.down}</span>
        <Button variant="secondary" size="sm" onClick={() => void session.retry()}>
          {text.retry}
        </Button>
      </div>
    );
  }
  return null;
}
