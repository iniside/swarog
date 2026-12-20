import { useState } from 'react';
import type { ReactNode } from 'react';
import { Eye, EyeOff, ShieldCheck } from 'lucide-react';
import { useLocation, useNavigate } from 'react-router';
import { Input } from '@kovan/ds/components/Field';
import type { InputProps } from '@kovan/ds/components/Field';
import { useText } from '../../i18n';
import { authText } from '../../i18n/account';
import { emit } from '../../state/hood';
import { useSession } from '../../state/session';

export const isEmail = (value: string) => /^[^\s@]+@[^\s@]+\.[^\s@]{2,}$/.test(value.trim());

export function passwordRules(password: string, email: string, text: typeof authText.en) {
  const local = email.split('@')[0]?.toLowerCase() ?? '';
  return [
    { label: text.ruleLength, met: password.length >= 10 },
    { label: text.ruleLetter, met: /[a-ząćęłńóśźż]/.test(password) && /[A-ZĄĆĘŁŃÓŚŹŻ]/.test(password) },
    { label: text.ruleNumber, met: /\d/.test(password) },
    { label: text.ruleEmail, met: password.length > 0 && (local.length < 3 || !password.toLowerCase().includes(local)) },
  ];
}

export function fromPath(state: unknown): string {
  const from = (state as { from?: unknown } | null)?.from;
  if (typeof from === 'string' && from.startsWith('/') && !from.startsWith('/signin')) return from;
  if (from && typeof from === 'object' && 'pathname' in from && typeof from.pathname === 'string') return from.pathname;
  return '/account';
}

export function useSignInAs() {
  const signIn = useSession((s) => s.signIn);
  const navigate = useNavigate();
  const location = useLocation();
  return (customer_id: string, method: 'demo' | 'password' | 'register') => {
    signIn(customer_id);
    emit({
      name: method === 'register' ? 'accounts.user_registered' : 'accounts.signed_in',
      plain: method === 'register' ? { en: 'Swarog created the customer account', pl: 'Swarog założył konto klienta' } : { en: 'Swarog signed the customer in', pl: 'Swarog zalogował klienta' },
      source: 'shop',
      destination: 'swarog',
      path: ['shop', 'swarog'],
      payload: { customer_id, method, token: 'at+jwt, 15 min' },
      proposed: false,
    });
    navigate(fromPath(location.state), { replace: true });
  };
}

export function PasswordInput(props: Omit<InputProps, 'type'>) {
  const text = useText(authText);
  const [shown, setShown] = useState(false);
  return (
    <div className="relative">
      <Input {...props} type={shown ? 'text' : 'password'} />
      <button
        type="button"
        aria-label={shown ? text.hide : text.show}
        aria-pressed={shown}
        onClick={() => setShown((v) => !v)}
        className="focus-ring absolute right-1 top-6.5 flex size-10 items-center justify-center rounded-skin text-muted transition motion-strike hover:text-text"
      >
        {shown ? <EyeOff aria-hidden="true" className="size-5" /> : <Eye aria-hidden="true" className="size-5" />}
      </button>
    </div>
  );
}

export function AuthFrame({ title, lead, children, aside }: { title: string; lead: string; children: ReactNode; aside?: ReactNode }) {
  const text = useText(authText);
  return (
    <div className="grid gap-10 py-4 lg:grid-cols-5 lg:gap-16 lg:py-10">
      <div className="flex flex-col gap-8 lg:col-span-3">
        <div className="flex flex-col gap-2">
          <h1 className="type-display-xl">{title}</h1>
          <p className="type-body-lg text-muted">{lead}</p>
        </div>
        {children}
        <p className="flex items-start gap-2 type-caption text-muted">
          <ShieldCheck aria-hidden="true" className="size-4 shrink-0 text-accent" />
          <span>{text.simulated}</span>
        </p>
      </div>
      <aside className="relative hidden overflow-hidden rounded-skin border-skin border-line bg-surface p-8 lg:col-span-2 lg:flex lg:flex-col lg:justify-end">
        <svg aria-hidden="true" viewBox="0 0 200 200" className="absolute -right-10 -top-10 size-80 text-accent opacity-30 motion-safe:animate-pulse">
          <path d="M100 10 Q150 70 112 110 Q102 88 88 84 Q100 124 72 152 Q38 118 60 78 Q70 102 84 98 Q66 50 100 10 Z" className="fill-current" />
        </svg>
        <div className="relative flex flex-col gap-3">{aside}</div>
      </aside>
    </div>
  );
}
