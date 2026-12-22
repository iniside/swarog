import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { useText } from '../../i18n/core';
import { Refused } from './api';
import { useSaveForm } from './Form';
import { forgetMailLink, useMailLink } from './mailLink';
import { Go, MailPage, Outcome, WithAccounts } from './MailPage';
import { mailText } from './mailText';
import { answerLost, session, useAccount } from './session';

export function VerifyPage() {
  const link = useMailLink('verify');
  return (
    <WithAccounts>
      <Verify key={link.turn} turn={link.turn} token={link.token} />
    </WithAccounts>
  );
}

/** A press of a button, never the visit alone: mail scanners open links. */
function Verify({ token, turn }: { token?: string; turn: number }) {
  const text = useText(mailText);
  const signedIn = useAccount().status === 'signedIn';
  const [outcome, setOutcome] = useState<'done' | 'dead'>();
  const end = (how: 'done' | 'dead') => {
    setOutcome(how);
    forgetMailLink('verify', turn);
  };
  const form = useSaveForm({
    check: () => ({}),
    save: async () => {
      const status = await session.verifyEmail(token!);
      if (status !== 204) throw new Refused(status);
    },
    saved: () => end('done'),
    refused: (status) => {
      if (status === 404) end('dead');
    },
  });

  // Signed out, the profile page asks to sign in first and comes back.
  const onward = (
    <>
      <Go to="/account/profile">{text.toProfile}</Go>
      {!signedIn && (
        <Go to="/" quiet>
          {text.toShop}
        </Go>
      )}
    </>
  );
  if (outcome === 'done') {
    return (
      <Outcome title={text.verifiedTitle} body={text.verifiedBody}>
        {onward}
      </Outcome>
    );
  }
  if (outcome === 'dead') {
    return (
      <Outcome title={text.deadTitle} body={text.deadVerify}>
        {onward}
      </Outcome>
    );
  }
  if (!token) {
    return (
      <Outcome title={text.reopenTitle} body={text.reopenVerify}>
        {onward}
      </Outcome>
    );
  }
  return (
    <MailPage title={text.verifyTitle} lead={text.verifyLead}>
      <form onSubmit={(event) => void form.submit(event)} className="flex flex-col items-start gap-4">
        {form.status !== undefined && (
          <div ref={form.alert} tabIndex={-1} className="focus-ring self-stretch rounded-skin">
            <Banner tone="danger" title={text.verifyFailed}>
              {form.status === 429 ? text.limitedBody : form.status === 503 ? text.busyBody : answerLost(form.status) ? text.verifyLost : text.failedBody}
            </Banner>
          </div>
        )}
        <Button type="submit" loading={form.busy}>
          {text.verify}
        </Button>
      </form>
    </MailPage>
  );
}
