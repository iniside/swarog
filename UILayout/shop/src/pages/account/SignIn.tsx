import { useState } from 'react';
import type { FormEvent } from 'react';
import { Briefcase, Flame } from 'lucide-react';
import { Link, useLocation } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Input } from '@kovan/ds/components/Field';
import { Banner } from '@kovan/ds/components/Feedback';
import { authApi } from '../../api/account';
import { ApiError } from '../../api/mock/control';
import { AuthFrame, PasswordInput, isEmail, useSignInAs } from '../../features/account/auth';
import { useText } from '../../i18n';
import { accountText, authText } from '../../i18n/account';
import { useSession } from '../../state/session';

export function SignIn() {
  const text = useText(authText);
  const x = useText(accountText);
  const location = useLocation();
  const customer = useSession((s) => s.customer);
  const signOut = useSession((s) => s.signOut);
  const signInAs = useSignInAs();
  const [email, setEmail] = useState('');
  const [password, setPassword] = useState('');
  const [errors, setErrors] = useState<{ email?: string; password?: string }>({});
  const [failed, setFailed] = useState<'wrong' | 'down' | undefined>();
  const [busy, setBusy] = useState(false);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const next = {
      email: email.trim() === '' ? text.emailRequired : !isEmail(email) ? text.emailInvalid : undefined,
      password: password === '' ? text.passwordRequired : undefined,
    };
    setErrors(next);
    setFailed(undefined);
    if (next.email || next.password) return;
    setBusy(true);
    try {
      const { customer_id } = await authApi.signIn(email, password);
      signInAs(customer_id, 'password');
    } catch (error) {
      setFailed(error instanceof ApiError && error.kind === 'Unavailable' ? 'down' : 'wrong');
      setBusy(false);
    }
  };

  const aside = (
    <>
      <p className="type-display-lg">KOVAN<span className="text-accent">.</span></p>
      <p className="text-muted">{x.overviewLead}</p>
    </>
  );

  if (customer) {
    return (
      <AuthFrame title={text.signInTitle} lead={text.signInLead} aside={aside}>
        <Banner tone="success" title={text.alreadyTitle(customer.name)}>
          {text.alreadyBody}
        </Banner>
        <div className="flex flex-wrap gap-3">
          <Link to="/account" className="focus-ring inline-flex min-h-11 items-center rounded-skin border-skin border-accent bg-accent px-4 font-semibold text-on-accent transition motion-strike hover:shadow-glow">
            {text.toAccount}
          </Link>
          <Button variant="secondary" onClick={signOut}>
            {x.signOut}
          </Button>
        </div>
      </AuthFrame>
    );
  }

  return (
    <AuthFrame title={text.signInTitle} lead={text.signInLead} aside={aside}>
      <section aria-labelledby="demo-accounts" className="flex flex-col gap-4 rounded-skin border-skin border-accent bg-surface p-5 shadow-glow">
        <div className="flex flex-col gap-1">
          <h2 id="demo-accounts" className="type-title">
            {text.demoTitle}
          </h2>
          <p className="type-small text-muted">{text.demoBody}</p>
        </div>
        <div className="grid gap-3 sm:grid-cols-2">
          <button
            type="button"
            onClick={() => signInAs('c-anna', 'demo')}
            className="focus-ring flex min-h-11 items-start gap-3 rounded-skin border-skin border-accent bg-accent p-4 text-left text-on-accent transition motion-strike hover:shadow-glow active:translate-y-px"
          >
            <Flame aria-hidden="true" className="mt-1 size-5 shrink-0" />
            <span className="flex flex-col">
              <span className="font-semibold">{text.demoAnna}</span>
              <span className="type-caption">{text.demoAnnaHint}</span>
            </span>
          </button>
          <button
            type="button"
            onClick={() => signInAs('c-marek', 'demo')}
            className="focus-ring flex min-h-11 items-start gap-3 rounded-skin border-skin border-line p-4 text-left transition motion-strike hover:border-text active:translate-y-px"
          >
            <Briefcase aria-hidden="true" className="mt-1 size-5 shrink-0 text-accent" />
            <span className="flex flex-col">
              <span className="font-semibold">{text.demoMarek}</span>
              <span className="type-caption text-muted">{text.demoMarekHint}</span>
            </span>
          </button>
        </div>
      </section>

      <div className="flex items-center gap-4 type-small text-muted">
        <span aria-hidden="true" className="h-px flex-1 bg-line" />
        <span>{text.or}</span>
        <span aria-hidden="true" className="h-px flex-1 bg-line" />
      </div>

      <form noValidate onSubmit={submit} className="flex flex-col gap-5">
        {failed ? (
          <Banner tone="danger" title={failed === 'down' ? x.failed : text.wrong}>
            {failed === 'down' ? x.failedBody : text.wrongBody}
          </Banner>
        ) : null}
        <Input label={text.email} type="email" autoComplete="email" inputMode="email" value={email} error={errors.email} onChange={(event) => setEmail(event.target.value)} />
        <PasswordInput label={text.password} autoComplete="current-password" value={password} error={errors.password} onChange={(event) => setPassword(event.target.value)} />
        <div className="flex flex-wrap items-center justify-between gap-4">
          <Button type="submit" size="lg" loading={busy}>
            {text.submit}
          </Button>
          <Link to="/reset" state={location.state} className="focus-ring inline-flex min-h-11 items-center rounded-sm type-small font-semibold text-accent hover:underline">
            {text.forgot}
          </Link>
        </div>
      </form>

      <p className="type-small text-muted">
        {text.noAccount}{' '}
        <Link to="/register" state={location.state} className="focus-ring inline-flex min-h-11 items-center rounded-sm font-semibold text-accent hover:underline">
          {text.register}
        </Link>
      </p>
    </AuthFrame>
  );
}
