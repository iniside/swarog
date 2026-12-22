import { useState } from 'react';
import type { ReactNode } from 'react';
import { Eye, EyeOff } from 'lucide-react';
import { Input } from '@kovan/ds/components/Field';
import type { InputProps } from '@kovan/ds/components/Field';
import { useText } from '../../i18n/core';
import { accountText } from './text';

export function PasswordInput(props: Omit<InputProps, 'type'>) {
  const text = useText(accountText);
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

export function AuthFrame({ title, lead, children }: { title: string; lead: string; children: ReactNode }) {
  const text = useText(accountText);
  return (
    <div className="grid gap-10 py-4 lg:grid-cols-5 lg:gap-16 lg:py-10">
      <div className="flex flex-col gap-8 lg:col-span-3">
        <div className="flex flex-col gap-2">
          <h1 className="type-display-xl">{title}</h1>
          <p className="type-body-lg text-muted">{lead}</p>
        </div>
        {children}
      </div>
      <aside className="relative hidden overflow-hidden rounded-skin border-skin border-line bg-surface p-8 lg:col-span-2 lg:flex lg:min-h-96 lg:flex-col lg:justify-end">
        <svg aria-hidden="true" viewBox="0 0 200 200" className="absolute -right-10 -top-10 size-80 text-accent opacity-30 motion-safe:animate-pulse">
          <path d="M100 10 Q150 70 112 110 Q102 88 88 84 Q100 124 72 152 Q38 118 60 78 Q70 102 84 98 Q66 50 100 10 Z" className="fill-current" />
        </svg>
        <div className="relative flex flex-col gap-3">
          <h2 className="type-heading">{text.asideTitle}</h2>
          <ul className="flex list-disc flex-col gap-1 pl-5 text-muted">
            {text.asidePoints.map((point) => (
              <li key={point}>{point}</li>
            ))}
          </ul>
        </div>
      </aside>
    </div>
  );
}
