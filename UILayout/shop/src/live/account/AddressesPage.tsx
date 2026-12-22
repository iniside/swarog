import { useCallback, useEffect, useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Badge, Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Modal } from '@kovan/ds/components/Overlay';
import { Empty, StateView } from '../../app/StateView';
import { useText } from '../../i18n/core';
import type { Async } from '../../lib/useAsync';
import { AddressDialog } from './AddressDialog';
import { deleteAddress, listAddresses, MAX_ADDRESSES, updateAddress } from './addresses';
import type { SavedAddress } from './addresses';
import { statusOf } from './api';
import { pagesText, refusalBody } from './pagesText';

/** The book; reading it again keeps the list on the page. */
function useAddresses() {
  const [state, setState] = useState<Async<SavedAddress[]>>({ status: 'loading' });
  const read = useCallback(
    () =>
      listAddresses().then(
        (data) => setState({ status: 'ready', data }),
        (error) => setState((now) => (now.status === 'ready' ? now : { status: 'error', error })),
      ),
    [],
  );
  useEffect(() => void read(), [read]);
  const retry = () => {
    setState({ status: 'loading' });
    void read();
  };
  return { state, read, retry };
}

const nameOf = (saved: SavedAddress) => saved.label || `${saved.address.line1}, ${saved.address.city}`;

export function AddressesPage() {
  const text = useText(pagesText);
  const { state, read, retry } = useAddresses();
  const [editing, setEditing] = useState<SavedAddress | 'new'>();
  const [removing, setRemoving] = useState<SavedAddress>();
  const [notice, setNotice] = useState('');
  const [busy, setBusy] = useState(false);
  const count = state.status === 'ready' ? state.data.length : 0;

  const open = (what: SavedAddress | 'new') => {
    setNotice('');
    setEditing(what);
  };

  /** Another tab may have changed the book: after a NotFound it is read again. */
  const refused = (status: number) => {
    if (status === 404) {
      setEditing(undefined);
      setNotice(text.gone);
    }
    if (status === 404 || status === 409) void read();
  };

  async function change(action: () => Promise<unknown>) {
    setBusy(true);
    setNotice('');
    try {
      await action();
    } catch (error) {
      const status = statusOf(error);
      if (status === 404) setNotice(text.gone);
      else setNotice(`${text.changeFailed}. ${refusalBody(text, status)}`);
    }
    await read();
    setBusy(false);
    setRemoving(undefined);
  }

  const add = (
    <Button onClick={() => open('new')} className="self-start">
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
            <Empty title={text.emptyTitle} body={text.emptyBody} action={add} />
          ) : (
            <>
              {addresses.length < MAX_ADDRESSES ? add : <p className="text-muted">{text.full}</p>}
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
                          disabled={busy}
                          aria-label={text.makeDefaultLabel(nameOf(saved))}
                          onClick={() => void change(() => updateAddress(saved.id, { label: saved.label, address: saved.address, is_default: true }))}
                        >
                          {text.makeDefault}
                        </Button>
                      )}
                      <Button variant="ghost" aria-label={text.removeLabel(nameOf(saved))} onClick={() => setRemoving(saved)}>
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
          existing={editing === 'new' ? undefined : editing}
          first={editing === 'new' && count === 0}
          onClose={() => setEditing(undefined)}
          onRefused={refused}
          onSaved={() => {
            setEditing(undefined);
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
            <Button variant="danger" loading={busy} onClick={() => removing && void change(() => deleteAddress(removing.id))}>
              {text.remove}
            </Button>
          </>
        }
      >
        {removing && (
          <p>
            {text.deleteBody(nameOf(removing))} {removing.is_default && count > 1 && text.deleteDefault}
          </p>
        )}
      </Modal>
    </>
  );
}
