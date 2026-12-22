import { useState } from 'react';
import { RuleList } from '@kovan/ds/components/Account';
import { Button } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { useText } from '../../i18n/core';
import { Refused } from './api';
import { useSaveForm } from './Form';
import { PasswordInput } from './Frame';
import { forgetMailLink, useMailLink } from './mailLink';
import { Go, MailPage, Outcome, WithAccounts } from './MailPage';
import { mailText } from './mailText';
import { passwordRules } from './rules';
import { answerLost, session } from './session';
import { accountText } from './text';

export function ResetPage() {
  const link = useMailLink('reset');
  return (
    <WithAccounts>
      <Reset key={link.turn} turn={link.turn} token={link.token} />
    </WithAccounts>
  );
}

function Reset({ token, turn }: { token?: string; turn: number }) {
  const text = useText(mailText);
  const account = useText(accountText);
  const [password, setPassword] = useState('');
  const [outcome, setOutcome] = useState<'done' | 'dead' | 'lost'>();

  /** The token is of no more use. */
  const end = (how: 'done' | 'dead' | 'lost') => {
    setOutcome(how);
    setPassword('');
    forgetMailLink('reset', turn);
  };

  const form = useSaveForm({
    check: () => ({ new_password: password ? undefined : account.passwordRequired }),
    save: async () => {
      const status = await session.resetPassword(token!, password);
      if (status !== 204) throw new Refused(status);
    },
    saved: () => end('done'),
    refused: (status) => {
      if (status === 400) return { new_password: text.weak };
      if (status === 404) end('dead');
      else if (answerLost(status)) end('lost');
    },
  });

  const ask = <Go to="/forgot">{text.askAgain}</Go>;
  if (outcome === 'done') {
    return (
      <Outcome title={text.doneTitle} body={text.doneBody}>
        <Go to="/signin">{text.signIn}</Go>
      </Outcome>
    );
  }
  if (outcome === 'dead') {
    return (
      <Outcome title={text.deadTitle} body={text.deadReset}>
        {ask}
      </Outcome>
    );
  }
  if (outcome === 'lost') {
    return (
      <Outcome title={text.lostTitle} body={text.lostReset}>
        <Go to="/signin">{text.signIn}</Go>
        <Go to="/forgot" quiet>
          {text.askAgain}
        </Go>
      </Outcome>
    );
  }
  if (!token) {
    return (
      <Outcome title={text.reopenTitle} body={text.reopenReset}>
        {ask}
      </Outcome>
    );
  }

  // The page does not know the address, so only the server can tell that the password is it.
  const rules = passwordRules(password, '');
  return (
    <MailPage title={text.resetTitle} lead={text.resetLead}>
      <form noValidate onSubmit={(event) => void form.submit(event)} className="flex flex-col gap-4">
        {form.status !== undefined && (
          <div ref={form.alert} tabIndex={-1} className="focus-ring rounded-skin">
            <Banner tone="danger" title={text.resetFailed}>
              {form.status === 400 ? text.weak : form.status === 429 ? text.limitedBody : form.status === 503 ? text.busyBody : text.failedBody}
            </Banner>
          </div>
        )}
        <PasswordInput id="new_password" name="new_password" autoComplete="new-password" required label={text.newPassword} value={password} error={form.errors.new_password} onChange={(e) => setPassword(e.target.value)} />
        <RuleList
          label={account.rulesLabel}
          metLabel={account.met}
          missingLabel={account.missing}
          rules={[
            { label: account.ruleLength, met: rules.length },
            { label: account.ruleCases, met: rules.cases },
            { label: account.ruleDigit, met: rules.digit },
          ]}
        />
        <p className="type-caption text-muted">{text.notEmail}</p>
        <Button type="submit" loading={form.busy}>
          {text.setPassword}
        </Button>
      </form>
    </MailPage>
  );
}
