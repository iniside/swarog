import { useState } from 'react';
import type { FormEvent } from 'react';
import { Link, useLocation } from 'react-router';
import { RuleList } from '@kovan/ds/components/Account';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox } from '@kovan/ds/components/Choice';
import { Input } from '@kovan/ds/components/Field';
import { Banner } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { authApi } from '../../api/account';
import { ApiError } from '../../api/mock/control';
import { AuthFrame, PasswordInput, isEmail, passwordRules, useSignInAs } from '../../features/account/auth';
import { useText } from '../../i18n';
import { accountText, authText } from '../../i18n/account';

type Errors = Partial<Record<'name' | 'email' | 'password' | 'consent', string>>;

export function Register() {
  const text = useText(authText);
  const x = useText(accountText);
  const location = useLocation();
  const toast = useToast();
  const signInAs = useSignInAs();
  const [name, setName] = useState('');
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [consent, setConsent] = useState(false);
  const [marketing, setMarketing] = useState(false);
  const [errors, setErrors] = useState<Errors>({});
  const [failure, setFailure] = useState<'taken' | 'down' | undefined>();
  const [busy, setBusy] = useState(false);
  const rules = passwordRules(password, email, text);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const next: Errors = {
      name: name.trim().length < 2 ? text.nameRequired : undefined,
      email: email.trim() === '' ? text.emailRequired : !isEmail(email) ? text.emailInvalid : undefined,
      password: rules.every((r) => r.met) ? undefined : text.passwordWeak,
      consent: consent ? undefined : text.consentRequired,
    };
    setErrors(next);
    setFailure(undefined);
    if (Object.values(next).some(Boolean)) return;
    setBusy(true);
    try {
      const { customer_id } = await authApi.register({ name, email, password, marketing });
      toast({ tone: 'success', title: text.created(name.trim().split(' ')[0] ?? name) });
      signInAs(customer_id, 'register');
    } catch (error) {
      setFailure(error instanceof ApiError && error.kind === 'Conflict' ? 'taken' : 'down');
      setBusy(false);
    }
  };

  return (
    <AuthFrame
      title={text.registerTitle}
      lead={text.registerLead}
      aside={
        <ul className="flex flex-col gap-3">
          {[x.sections.orders, x.sections.loyalty, x.sections.subscriptions, x.sections.giftCards].map((item) => (
            <li key={item} className="flex items-center gap-3 type-title">
              <span aria-hidden="true" className="size-2 rounded-pill bg-accent" />
              {item}
            </li>
          ))}
        </ul>
      }
    >
      <form noValidate onSubmit={submit} className="flex flex-col gap-5">
        {failure ? (
          <Banner
            tone="danger"
            title={failure === 'taken' ? text.taken : x.failed}
            action={
              failure === 'taken' ? (
                <Link to="/signin" state={location.state} className="focus-ring inline-flex min-h-11 items-center rounded-sm px-2 type-small font-semibold text-accent">
                  {text.submit}
                </Link>
              ) : undefined
            }
          >
            {failure === 'taken' ? text.takenBody : x.failedBody}
          </Banner>
        ) : null}
        <Input label={text.name} autoComplete="name" value={name} error={errors.name} onChange={(event) => setName(event.target.value)} />
        <Input label={text.email} type="email" autoComplete="email" inputMode="email" value={email} error={errors.email} onChange={(event) => setEmail(event.target.value)} />
        <div className="flex flex-col gap-3">
          <PasswordInput label={text.newPassword} autoComplete="new-password" value={password} error={errors.password} onChange={(event) => setPassword(event.target.value)} />
          <RuleList label={text.rulesLabel} rules={rules} metLabel={text.met} missingLabel={text.missing} />
        </div>
        <div className="flex flex-col gap-1 border-t border-line pt-4">
          <Checkbox label={text.consent} hint={text.consentHint} checked={consent} aria-invalid={errors.consent ? true : undefined} onChange={(event) => setConsent(event.target.checked)} />
          {errors.consent ? (
            <p role="alert" className="type-caption text-danger">
              {errors.consent}
            </p>
          ) : null}
          <Checkbox label={text.marketing} hint={text.marketingHint} checked={marketing} onChange={(event) => setMarketing(event.target.checked)} />
        </div>
        <div className="flex flex-wrap items-center gap-4">
          <Button type="submit" size="lg" loading={busy}>
            {text.create}
          </Button>
          <p className="type-small text-muted">
            {text.haveAccount}{' '}
            <Link to="/signin" state={location.state} className="focus-ring inline-flex min-h-11 items-center rounded-sm font-semibold text-accent hover:underline">
              {text.submit}
            </Link>
          </p>
        </div>
      </form>
    </AuthFrame>
  );
}
