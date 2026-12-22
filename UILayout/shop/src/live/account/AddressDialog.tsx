import { useRef, useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox } from '@kovan/ds/components/Choice';
import { Banner } from '@kovan/ds/components/Feedback';
import { Modal } from '@kovan/ds/components/Overlay';
import { useText } from '../../i18n/core';
import { addAddress, listAddresses, updateAddress } from './addresses';
import type { Address, Entry, SavedAddress } from './addresses';
import { ADDRESS_KEYS, addressOf, AddressFields, ENTRY_KEYS, fieldErrors, fieldsOf } from './addressFields';
import { Refused, statusOf } from './api';
import { useSaveForm } from './Form';
import { pagesText, refusalBody } from './pagesText';
import { clean } from './rules';

const lost = (error: unknown) => statusOf(error) === 0 || statusOf(error) >= 500;

/** Whether `saved` holds what `sent` holds. */
const holds = (saved: SavedAddress, sent: Entry) => saved.label === sent.label && ADDRESS_KEYS.every((key) => saved.address[key as keyof Address] === sent.address[key as keyof Address]);

/** The customer unticked the default, but the book already holds this address as it: a save never takes that away. */
const DEFAULT_STAYS = -1;

/** `existing` is absent for a new address; `known` are the ids listed when it opened; `first` when the book is empty. */
export function AddressDialog({ existing, known, first, onClose, onSaved, onRefused }: { existing?: SavedAddress; known: string[]; first: boolean; onClose: () => void; onSaved: () => void; onRefused: (status: number) => void }) {
  const text = useText(pagesText);
  const [draft, setDraft] = useState(() => fieldsOf(existing?.address, existing?.label));
  const [asDefault, setAsDefault] = useState(existing?.is_default ?? false);
  const entry = (): Entry => ({ label: clean(draft.label), address: addressOf(draft), is_default: asDefault });

  // The form as it is now, for a save that goes on after the customer typed again.
  const current = useRef(entry);
  current.current = entry;
  // An add without an answer may be in the book already: until a read says, it is not sent again.
  const unanswered = useRef<{ entry: Entry; known: string[] }>(undefined);
  /** The entry an unanswered add left in the book: from then on this dialog edits it. */
  const landed = useRef<SavedAddress>(undefined);
  const arrived = async () => {
    const before = unanswered.current!;
    landed.current = (await listAddresses()).find((saved) => !before.known.includes(saved.id) && holds(saved, before.entry));
    unanswered.current = undefined;
    return landed.current;
  };
  // A save without an answer may have made the address the default.
  const askedDefault = useRef(false);
  const update = async (id: string, sent: Entry) => {
    try {
      await updateAddress(id, sent);
    } catch (error) {
      if (lost(error)) askedDefault.current ||= sent.is_default;
      throw error;
    }
  };
  /** Nothing is reported saved until the book holds what the form says: after a lost answer only the book knows. */
  const bringUpToDate = async (id: string) => {
    const held = (await listAddresses()).find((saved) => saved.id === id);
    if (!held) throw new Refused(404);
    const now = current.current();
    if (!holds(held, now) || (now.is_default && !held.is_default)) await update(id, now);
    if (askedDefault.current && held.is_default && !now.is_default) throw new Refused(DEFAULT_STAYS);
  };
  const add = async () => {
    // A failed read leaves the add in doubt and unsent.
    if (unanswered.current) await arrived().catch(() => Promise.reject(new Refused(0)));
    if (landed.current) return bringUpToDate(landed.current.id);
    const sent = { entry: entry(), known };
    try {
      await addAddress(sent.entry);
    } catch (error) {
      if (!lost(error)) throw error;
      unanswered.current = sent;
      askedDefault.current ||= sent.entry.is_default;
      const found = await arrived().catch(() => undefined);
      if (!found) throw error;
      await bringUpToDate(found.id);
    }
  };

  const form = useSaveForm({
    check: () => fieldErrors(draft, ENTRY_KEYS, text),
    save: () => {
      if (!existing) return add();
      // A default asked for in a lost save may have been taken: unticking it then needs the book's word.
      return askedDefault.current && !asDefault ? bringUpToDate(existing.id) : update(existing.id, entry());
    },
    saved: onSaved,
    refused: (status) => {
      if (status !== DEFAULT_STAYS) return onRefused(status);
      setAsDefault(true);
      // The list is read again, as after a save that may have happened.
      onRefused(0);
    },
  });

  return (
    <Modal
      open
      onClose={onClose}
      title={existing ? text.editTitle : text.newTitle}
      closeLabel={text.close}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            {text.cancel}
          </Button>
          <Button type="submit" form="address-form" loading={form.busy}>
            {text.save}
          </Button>
        </>
      }
    >
      <form id="address-form" noValidate onSubmit={(event) => void form.submit(event)} className="grid gap-4 sm:grid-cols-2">
        {form.status !== undefined && (
          <div ref={form.alert} tabIndex={-1} className="focus-ring rounded-skin sm:col-span-2">
            <Banner tone="danger" title={form.status === DEFAULT_STAYS ? text.defaultStaysTitle : form.status === 0 || form.status >= 500 ? text.addressUnsure : text.addressFailed}>
              {form.status === 409 ? text.full : form.status === DEFAULT_STAYS ? text.defaultStays : refusalBody(text, form.status)}
            </Banner>
          </div>
        )}
        <AddressFields keys={ENTRY_KEYS} fields={draft} errors={form.errors} autoFocus="label" onChange={(key, value) => setDraft((now) => ({ ...now, [key]: value }))} />
        <div className="sm:col-span-2">
          {first ? (
            <p className="type-small text-muted">{text.firstIsDefault}</p>
          ) : existing?.is_default ? null : (
            <Checkbox label={text.useAsDefault} checked={asDefault} onChange={(e) => setAsDefault(e.target.checked)} />
          )}
        </div>
      </form>
    </Modal>
  );
}
