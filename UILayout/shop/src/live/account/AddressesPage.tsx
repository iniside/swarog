import { useRef, useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Badge, Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Modal } from '@kovan/ds/components/Overlay';
import { Empty, StateView } from '../../app/StateView';
import { useText } from '../../i18n/core';
import { AddressDialog } from './AddressDialog';
import { deleteAddress, listAddresses, MAX_ADDRESSES, updateAddress } from './addresses';
import type { SavedAddress } from './addresses';
import { statusOf } from './api';
import { pagesText, refusalBody } from './pagesText';
import { useList } from './useList';

const nameOf = (saved: SavedAddress) => saved.label || `${saved.address.line1}, ${saved.address.city}`;

export function AddressesPage() {
  const text = useText(pagesText);
  const { state, read, retry } = useList(listAddresses);
  // A dialog's answer may arrive after it was cancelled and another opened: each acts on its own `turn` only.
  const turns = useRef(0);
  const [editing, setEditing] = useState<{ what: SavedAddress | 'new'; turn: number }>();
  const [removing, setRemoving] = useState<{ saved: SavedAddress; turn: number; busy: boolean }>();
  const [notice, setNotice] = useState('');
  const [busy, setBusy] = useState(0);
  const count = state.status === 'ready' ? state.data.length : 0;

  const open = (what: SavedAddress | 'new') => {
    setNotice('');
    setEditing({ what, turn: ++turns.current });
  };

  const closeEditing = (turn: number) => setEditing((now) => (now?.turn === turn ? undefined : now));

  /** Another tab may have changed the book, and a save without an answer may have happened: it is read again. */
  const refused = (turn: number, status: number) => {
    if (status === 404) {
      closeEditing(turn);
      setNotice(text.gone);
    }
    if (status === 404 || status === 409 || status === 0 || status >= 500) void read();
  };

  async function change(action: () => Promise<unknown>) {
    setBusy((n) => n + 1);
    setNotice('');
    try {
      await action();
    } catch (error) {
      const status = statusOf(error);
      if (status === 404) setNotice(text.gone);
      else setNotice(`${text.changeFailed}. ${refusalBody(text, status)}`);
    }
    await read();
    setBusy((n) => n - 1);
  }

  async function remove({ saved, turn }: { saved: SavedAddress; turn: number }) {
    setRemoving({ saved, turn, busy: true });
    await change(() => deleteAddress(saved.id));
    setRemoving((now) => (now?.turn === turn ? undefined : now));
  }

  const add = (className?: string) => (
    <Button onClick={() => open('new')} className={className}>
      {text.addAddress}
    </Button>
  );

  return (
    <>
      <div className="flex flex-col gap-2">
        <h1 className="type-display-lg">{text.addresses}</h1>
        <p className="text-muted">{text.addressesLead}</p>
      </div>
      {notice && (
        <div role="alert">
          <Banner tone="warning" title={notice} />
        </div>
      )}
      <StateView state={state} reload={retry} skeleton={<Skeleton className="h-40 w-full" label={text.loading} />}>
        {(addresses) =>
          addresses.length === 0 ? (
            <Empty title={text.emptyTitle} body={text.emptyBody} action={add()} />
          ) : (
            <>
              {addresses.length < MAX_ADDRESSES ? add('self-start') : <p className="text-muted">{text.full}</p>}
              <ul aria-label={text.listLabel} className="grid gap-4 md:grid-cols-2">
                {addresses.map((saved) => (
                  <li key={saved.id} className={`flex flex-col gap-4 rounded-skin border-skin bg-surface p-5 ${saved.is_default ? 'border-accent' : 'border-line'}`}>
                    <div className="flex items-start justify-between gap-3">
                      <h2 className="min-w-0 break-words type-title">{nameOf(saved)}</h2>
                      {saved.is_default && <Badge tone="accent">{text.defaultBadge}</Badge>}
                    </div>
                    <address className="flex flex-col break-words not-italic text-muted">
                      <span className="text-text">{saved.address.recipient}</span>
                      <span>{[saved.address.line1, saved.address.line2].filter(Boolean).join(', ')}</span>
                      <span>
                        {saved.address.postal_code} {saved.address.city}, {saved.address.country}
                      </span>
                      {saved.address.phone && <span>{saved.address.phone}</span>}
                    </address>
                    <div className="mt-auto flex flex-wrap gap-2">
                      <Button variant="secondary" aria-label={text.editLabel(nameOf(saved))} onClick={() => open(saved)}>
                        {text.edit}
                      </Button>
                      {!saved.is_default && (
                        <Button
                          variant="ghost"
                          disabled={busy > 0}
                          aria-label={text.makeDefaultLabel(nameOf(saved))}
                          onClick={() => void change(() => updateAddress(saved.id, { label: saved.label, address: saved.address, is_default: true }))}
                        >
                          {text.makeDefault}
                        </Button>
                      )}
                      <Button variant="ghost" aria-label={text.removeLabel(nameOf(saved))} onClick={() => setRemoving({ saved, turn: ++turns.current, busy: false })}>
                        {text.remove}
                      </Button>
                    </div>
                  </li>
                ))}
              </ul>
            </>
          )
        }
      </StateView>
      {editing && (
        <AddressDialog
          key={editing.turn}
          existing={editing.what === 'new' ? undefined : editing.what}
          known={state.status === 'ready' ? state.data.map((saved) => saved.id) : []}
          first={editing.what === 'new' && count === 0}
          onClose={() => setEditing(undefined)}
          onRefused={(status) => refused(editing.turn, status)}
          onSaved={() => {
            closeEditing(editing.turn);
            void read();
          }}
        />
      )}
      <Modal
        open={removing !== undefined}
        onClose={() => setRemoving(undefined)}
        title={text.deleteTitle}
        closeLabel={text.close}
        footer={
          <>
            <Button variant="ghost" onClick={() => setRemoving(undefined)}>
              {text.cancel}
            </Button>
            <Button variant="danger" loading={removing?.busy} onClick={() => removing && void remove(removing)}>
              {text.remove}
            </Button>
          </>
        }
      >
        {removing && (
          <p>
            {text.deleteBody(nameOf(removing.saved))} {removing.saved.is_default && count > 1 && text.deleteDefault}
          </p>
        )}
      </Modal>
    </>
  );
}
