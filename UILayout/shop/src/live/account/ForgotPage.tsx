import { useState } from 'react';
import { Link } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { useText } from '../../i18n/core';
import { Refused } from './api';
import { useSaveForm } from './Form';
import { Go, MailPage, Outcome, WithAccounts } from './MailPage';
import { mailText } from './mailText';
import { isAddress } from './rules';
import { session } from './session';
import { accountText } from './text';

export function ForgotPage() {
  return (
    <WithAccounts>
      <Forgot />
    </WithAccounts>
  );
}

function Forgot() {
  const text = useText(mailText);
  const account = useText(accountText);
  const [email, setEmail] = useState('');
  const [sent, setSent] = useState(false);
  const form = useSaveForm({
    check: () => ({ email: !email.trim() ? account.emailRequired : !isAddress(email) ? account.emailNoAt : undefined }),
    save: async () => {
      const status = await session.requestReset(email.trim());
      if (status !== 202) throw new Refused(status);
    },
    saved: () => setSent(true),
    refused: (status) => {
      if (status === 400) return { email: text.emailRefused };
    },
  });
  // One answer for every address: it must not tell whether the address has an account.
  if (sent) {
    return (
      <Outcome title={text.sentTitle} body={text.sentBody}>
        <Go to="/signin">{text.backToSignIn}</Go>
      </Outcome>
    );
  }
  return (
    <MailPage title={text.forgotTitle} lead={text.forgotLead}>
      <form noValidate onSubmit={(event) => void form.submit(event)} className="flex flex-col gap-4">
        {form.status !== undefined && (
          <div ref={form.alert} tabIndex={-1} className="focus-ring rounded-skin">
            <Banner tone="danger" title={text.requestFailed}>
              {form.status === 429 ? text.limitedBody : form.status === 503 ? text.busyBody : text.failedBody}
            </Banner>
          </div>
        )}
        <Input id="email" name="email" type="email" autoComplete="username" required label={account.email} value={email} error={form.errors.email} onChange={(e) => setEmail(e.target.value)} />
        <Button type="submit" loading={form.busy}>
          {text.sendLink}
        </Button>
      </form>
      <Link to="/signin" className="focus-ring self-start rounded-sm font-semibold underline">
        {text.backToSignIn}
      </Link>
    </MailPage>
  );
}
