import { useRef, useState } from 'react';
import { RuleList } from '@kovan/ds/components/Account';
import { Button } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { StateView } from '../../app/StateView';
import { useText } from '../../i18n/core';
import { useAsync } from '../../lib/useAsync';
import { Refused } from './api';
import { useSaveForm } from './Form';
import { PasswordInput } from './Frame';
import { loadMe } from './me';
import { pagesText } from './pagesText';
import { passwordRules } from './rules';
import { securityText } from './securityText';
import { session } from './session';
import { accountText } from './text';

export function PasswordPage() {
  const text = useText(securityText);
  const shared = useText(pagesText);
  const me = useAsync(loadMe, []);
  return (
    <>
      <div className="flex flex-col gap-2">
        <h1 className="type-display-lg">{text.password}</h1>
        <p className="text-muted">{text.passwordLead}</p>
      </div>
      <StateView state={me} reload={me.reload} skeleton={<Skeleton className="h-64 w-full max-w-md" label={shared.loading} />}>
        {({ email, guest }) => (email ? <PasswordForm email={email} /> : <p>{guest ? text.guestNoPassword : text.noPassword}</p>)}
      </StateView>
    </>
  );
}

function PasswordForm({ email }: { email: string }) {
  const text = useText(securityText);
  const shared = useText(pagesText);
  const account = useText(accountText);
  const [current, setCurrent] = useState('');
  const [next, setNext] = useState('');
  const [done, setDone] = useState(false);
  const reason = useRef('');

  const form = useSaveForm({
    check: () => {
      setDone(false);
      return { current_password: current ? undefined : text.currentRequired, new_password: next ? undefined : account.passwordRequired };
    },
    save: async () => {
      const status = await session.changePassword(current, next, (said) => (reason.current = said));
      if (status !== 200) throw new Refused(status, reason.current);
    },
    saved: () => {
      setCurrent('');
      setNext('');
      setDone(true);
    },
    refused: (status) => {
      if (status === 403) return { current_password: text.wrongCurrent };
      if (status === 400) return { new_password: text.newRefused };
    },
  });
  const rules = passwordRules(next, email);
  const why = (status: number) =>
    status === 403
      ? text.wrongCurrent
      : status === 400
        ? text.newRefused
        : status === 409
          ? text.noPassword
          : status === 429
            ? shared.limitedBody
            : status === 401
              ? text.sessionRefused
              : shared.unavailableBody;

  return (
    <form noValidate onSubmit={(event) => void form.submit(event)} className="flex max-w-md flex-col gap-4">
      {form.status !== undefined && (
        <div ref={form.alert} tabIndex={-1} className="focus-ring rounded-skin">
          <Banner tone="danger" title={text.passwordFailed}>
            {why(form.status)}
          </Banner>
        </div>
      )}
      {/* For the password manager: which account this password belongs to. */}
      <input type="email" name="email" autoComplete="username" value={email} readOnly hidden />
      <PasswordInput id="current_password" autoComplete="current-password" required label={text.currentPassword} value={current} error={form.errors.current_password} onChange={(e) => setCurrent(e.target.value)} />
      <PasswordInput id="new_password" autoComplete="new-password" required label={text.newPassword} value={next} error={form.errors.new_password} onChange={(e) => setNext(e.target.value)} />
      <RuleList
        label={account.rulesLabel}
        metLabel={account.met}
        missingLabel={account.missing}
        rules={[
          { label: account.ruleLength, met: rules.length },
          { label: account.ruleCases, met: rules.cases },
          { label: account.ruleDigit, met: rules.digit },
          { label: account.ruleEmail, met: rules.notEmail },
        ]}
      />
      <Button type="submit" loading={form.busy} className="self-start">
        {text.changePassword}
      </Button>
      <p role="status" className="text-success">
        {done ? text.passwordChanged : ''}
      </p>
    </form>
  );
}
