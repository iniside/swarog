import { useEffect, useRef } from 'react';
import { useLocation } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { useText } from '../../i18n/core';
import { mailText } from './mailText';
import { session, useAccount } from './session';

/** The pages about the account. Registration's own is not one: leaving it is where the notice starts. */
const ofAccount = (path: string) => /^\/(account|verify)(\/|$)/.test(path);

/** Says after a registration that a mail was sent, on whichever page the customer lands. */
export function RegisteredNotice() {
  const text = useText(mailText);
  const { registered } = useAccount();
  const { pathname } = useLocation();
  const before = useRef(pathname);
  const earlier = typeof registered === 'object' ? registered : undefined;
  useEffect(() => {
    const from = before.current;
    before.current = pathname;
    if (ofAccount(from) && !ofAccount(pathname)) session.dismissRegistered();
  }, [pathname]);
  // The live region is always there, so what appears in it is read out.
  return (
    <div aria-live="polite">
      {registered && (
        <Banner
          className="mb-6"
          tone="success"
          title={earlier ? text.registeredEarlierTitle : text.registeredTitle}
          action={
            <Button variant="ghost" size="sm" onClick={() => session.dismissRegistered()}>
              {text.dismiss}
            </Button>
          }
        >
          {earlier ? text.registeredEarlierBody(earlier.email) : registered === 'guest' ? text.registeredGuestBody : text.registeredBody}
        </Banner>
      )}
    </div>
  );
}
