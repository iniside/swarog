import { useEffect } from 'react';
import { Link, Navigate, useLocation } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { useText } from '../../i18n/core';
import { securityText } from './securityText';
import { session } from './session';
import type { Note } from './session';

/** Where a deleted account lands; reached any other way it is the shop's front page. */
export function Goodbye() {
  const text = useText(securityText);
  const note = (useLocation().state as { note?: Note } | null)?.note;
  // Said once: a later visit to an account page asks to sign in.
  useEffect(() => session.clearNote(), []);
  if (!note) return <Navigate to="/" replace />;
  const sure = note === 'deleted';
  return (
    <div className="flex flex-col items-start gap-4 py-8">
      <h1 className="type-display-lg">{sure ? text.goodbyeTitle : text.unsureTitle}</h1>
      <p className="max-w-prose text-muted">{sure ? text.goodbyeBody : text.unsureBody}</p>
      <Link to="/" className={buttonClass({ variant: 'primary', size: 'md' })}>
        {text.toShop}
      </Link>
    </div>
  );
}
