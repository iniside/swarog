import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { useText } from '../../i18n/core';
import { session } from './session';
import { accountText } from './text';

/** `leave` is the sign-out itself. */
export function useSignOut(leave: () => Promise<number> = session.signOut) {
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  return {
    busy,
    failed,
    signOut: async () => {
      setBusy(true);
      setFailed(false);
      const status = await leave();
      setBusy(false);
      setFailed(status !== 204 && status !== 404);
    },
  };
}

export function SignOutButton({ busy, failed, signOut, label }: ReturnType<typeof useSignOut> & { label?: string }) {
  const text = useText(accountText);
  return (
    <>
      <Button variant="secondary" size="sm" loading={busy} onClick={() => void signOut()}>
        {label ?? text.signOut}
      </Button>
      {failed && (
        <p role="alert" className="type-caption text-danger">
          {text.signOutFailed}
        </p>
      )}
    </>
  );
}
