import { useState } from 'react';
import { Link, useLocation } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Modal } from '@kovan/ds/components/Overlay';
import { useText } from '../../i18n/core';
import { listOrders } from '../orders';
import { loadMe } from './me';
import { session, useAccount } from './session';
import { accountText } from './text';

type Loss = 'orders' | 'unread';

/** What signing out would lose for good: the orders of a guest, or `unread` when nobody could tell. */
async function lossOf(userId: string): Promise<Loss | undefined> {
  try {
    if (!(await loadMe(userId)).guest) return undefined;
    const { orders, next } = await listOrders('', userId);
    return orders.length > 0 || next !== '' ? 'orders' : undefined;
  } catch {
    return 'unread';
  }
}

/** `leave` is the sign-out itself. A guest who would lose orders is asked first. */
export function useSignOut(leave: () => Promise<number> = session.signOut) {
  const { userId, sid } = useAccount();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [asked, setAsked] = useState<{ loss: Loss; userId: string; sid?: string }>();

  async function go() {
    setBusy(true);
    setFailed(false);
    const status = await leave();
    setBusy(false);
    setAsked(undefined);
    setFailed(status !== 204 && status !== 404);
  }

  return {
    busy,
    failed,
    /** The question is about this very session. */
    loss: asked && asked.userId === userId && asked.sid === sid ? asked.loss : undefined,
    stay: () => setAsked(undefined),
    go,
    signOut: async () => {
      setBusy(true);
      setFailed(false);
      const loss = await lossOf(userId);
      const now = session.state.getState();
      if (now.status !== 'signedIn' || now.userId !== userId || loss) {
        setBusy(false);
        if (loss) setAsked({ loss, userId, sid: now.sid });
        return;
      }
      await go();
    },
  };
}

export function SignOutButton({ busy, failed, loss, stay, go, signOut, label }: ReturnType<typeof useSignOut> & { label?: string }) {
  const text = useText(accountText);
  const { guestsCannotRegister } = useAccount();
  const { pathname, search } = useLocation();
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
      <Modal
        open={loss !== undefined}
        onClose={stay}
        title={text.leaveTitle}
        closeLabel={text.leaveStay}
        footer={
          <>
            <Button variant="ghost" onClick={stay}>
              {text.leaveStay}
            </Button>
            {!guestsCannotRegister && (
              <Link to="/register" state={{ from: pathname + search }} onClick={stay} className={buttonClass({ variant: 'primary' })}>
                {text.register}
              </Link>
            )}
            <Button variant="danger" loading={busy} onClick={() => void go()}>
              {text.leaveAnyway}
            </Button>
          </>
        }
      >
        <p>
          {loss === 'unread' ? text.leaveUnread : text.leaveOrders} {!guestsCannotRegister && text.leaveKeep}
        </p>
      </Modal>
    </>
  );
}
