import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { useText } from '../../i18n/core';
import { session } from './session';
import { accountText } from './text';

export function useSignOut() {
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  return {
    busy,
    failed,
    signOut: async () => {
      setBusy(true);
      setFailed(false);
      const status = await session.signOut();
      setBusy(false);
      setFailed(status !== 204 && status !== 404);
    },
  };
}

export function SignOutButton({ busy, failed, signOut }: ReturnType<typeof useSignOut>) {
  const text = useText(accountText);
  return (
    <>
      <Button variant="secondary" size="sm" loading={busy} onClick={() => void signOut()}>
        {text.signOut}
      </Button>
      {failed && (
        <p role="alert" className="type-caption text-danger">
          {text.signOutFailed}
        </p>
      )}
    </>
  );
}
