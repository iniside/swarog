import { useEffect, useRef, useState } from 'react';
import type { FormEvent } from 'react';
import { MapPin, Pencil, Plus, Star, Trash2 } from 'lucide-react';
import { Button } from '@kovan/ds/components/Button';
import { Badge, Banner } from '@kovan/ds/components/Feedback';
import { Modal, useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { cx } from '@kovan/ds/lib/cx';
import { accountApi, useAccount } from '../../api/account';
import type { SavedAddress } from '../../api/contract/account';
import { Empty, StateView } from '../../app/StateView';
import {
  AddressFields,
  AddressLines,
  FIELD_ORDER,
  addressTitle,
  draftFrom,
  emptyDraft,
  toAddress,
  validateDraft,
  validateField,
} from '../../features/account/AddressFields';
import type { AddressDraft, DraftErrors, DraftKey } from '../../features/account/AddressFields';
import { PageHeader, RowsSkeleton, live, useAction, useCustomerId, useHoodOn } from '../../features/account/shared';
import { placesText } from '../../features/account/text/places';
import type { PlacesText } from '../../features/account/text/places';
import { useText } from '../../i18n';
import { useAsync } from '../../lib/useAsync';
import { emit } from '../../state/hood';
import type { Text } from '../../api/contract/catalog';

function report(name: string, plain: Text, payload: unknown) {
  emit({ name, plain, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], payload, proposed: true });
}

export function Addresses() {
  const id = useCustomerId();
  const hood = useHoodOn();
  const text = useText(placesText);
  const toast = useToast();
  const { busy, run } = useAction();
  const state = useAsync(() => accountApi.addresses(id), [id]);
  const current = useAccount((s) => s.records[id]?.addresses);
  const view = live(state, current);
  const [editing, setEditing] = useState<SavedAddress | 'new' | undefined>();

  const restore = (removed: SavedAddress) =>
    run('restore', () => accountApi.restoreAddress(id, removed), () => {
      report('account.address_restored', { en: placesText.en.eventRestored, pl: placesText.pl.eventRestored }, { customer_id: id, address_id: removed.id });
      toast({ tone: 'success', title: text.restored, body: addressTitle(removed, text) });
      state.reload();
    });

  const remove = (address: SavedAddress) =>
    run(`remove:${address.id}`, () => accountApi.removeAddress(id, address.id), (removed) => {
      report('account.address_removed', { en: placesText.en.eventRemoved, pl: placesText.pl.eventRemoved }, { customer_id: id, address_id: removed.id });
      toast({ title: text.removed, body: text.removedBody(addressTitle(removed, text)), actionLabel: text.undo, onAction: () => void restore(removed), ttlMs: 9000 });
    });

  const makeDefault = (address: SavedAddress) =>
    run(`default:${address.id}`, () => accountApi.setDefaultAddress(id, address.id), () => {
      report('account.default_address_changed', { en: placesText.en.eventDefault, pl: placesText.pl.eventDefault }, { customer_id: id, address_id: address.id });
      toast({ tone: 'success', title: text.defaultSet, body: text.defaultSetBody(addressTitle(address, text)) });
    });

  const save = async (draft: AddressDraft, existing?: SavedAddress) => {
    const label = draft.label.trim() || draft.city.trim();
    const saved = await run('save', () => accountApi.saveAddress(id, { id: existing?.id, label, address: toAddress(draft) }), (value) => {
      report('account.address_saved', { en: placesText.en.eventSaved, pl: placesText.pl.eventSaved }, { customer_id: id, address_id: value.id, created: !existing, postcode: value.address.postcode });
      toast({ tone: 'success', title: text.saved, body: text.savedBody(addressTitle(value, text)) });
    });
    if (saved) {
      setEditing(undefined);
      if (!existing) state.reload();
    }
  };

  const ready = view.status === 'ready' && view.data.length > 0;

  return (
    <div className="flex flex-col gap-8">
      <PageHeader
        title={text.addressesTitle}
        lead={text.addressesLead}
        action={
          ready ? (
            <Button iconStart={<Plus aria-hidden="true" className="size-5" />} onClick={() => setEditing('new')}>
              {text.add}
            </Button>
          ) : undefined
        }
      />
      <StateView state={view} reload={state.reload} skeleton={<RowsSkeleton rows={3} label={text.addressesLoading} />}>
        {(addresses) =>
          addresses.length === 0 ? (
            <Empty
              title={text.emptyTitle}
              body={text.emptyBody}
              action={
                <Button iconStart={<Plus aria-hidden="true" className="size-5" />} onClick={() => setEditing('new')}>
                  {text.addFirst}
                </Button>
              }
            />
          ) : (
            <HoodMarker on={hood} label={text.hoodAddresses}>
              <ul aria-label={text.listLabel} className="grid gap-4 md:grid-cols-2">
                {[...addresses]
                  .sort((a, b) => Number(b.is_default) - Number(a.is_default))
                  .map((address) => (
                    <AddressCard
                      key={address.id}
                      address={address}
                      text={text}
                      busy={busy}
                      onEdit={() => setEditing(address)}
                      onRemove={() => void remove(address)}
                      onDefault={() => void makeDefault(address)}
                    />
                  ))}
              </ul>
            </HoodMarker>
          )
        }
      </StateView>
      <AddressModal
        key={editing === undefined ? 'closed' : editing === 'new' ? 'new' : editing.id}
        open={editing !== undefined}
        existing={editing === 'new' ? undefined : editing}
        text={text}
        saving={busy === 'save'}
        onClose={() => setEditing(undefined)}
        onSave={save}
      />
    </div>
  );
}

function AddressCard({
  address,
  text,
  busy,
  onEdit,
  onRemove,
  onDefault,
}: {
  address: SavedAddress;
  text: PlacesText;
  busy?: string;
  onEdit: () => void;
  onRemove: () => void;
  onDefault: () => void;
}) {
  const title = addressTitle(address, text);
  return (
    <li
      className={cx(
        'flex flex-col gap-4 rounded-skin border-skin bg-surface p-5 transition motion-heat',
        address.is_default ? 'border-accent shadow-glow' : 'border-line',
      )}
    >
      <div className="flex items-start justify-between gap-3">
        <div className="flex items-center gap-3">
          <MapPin aria-hidden="true" className={cx('size-5 shrink-0', address.is_default ? 'text-accent' : 'text-muted')} />
          <h2 className="type-title">{title}</h2>
        </div>
        {address.is_default ? <Badge tone="accent">{text.defaultBadge}</Badge> : null}
      </div>
      <AddressLines address={address.address} text={text} />
      <div className="mt-auto flex flex-wrap gap-2 border-t-hairline border-line pt-4">
        <Button variant="secondary" iconStart={<Pencil aria-hidden="true" className="size-4" />} aria-label={text.editLabel(title)} onClick={onEdit}>
          {text.edit}
        </Button>
        {address.is_default ? null : (
          <Button
            variant="ghost"
            iconStart={<Star aria-hidden="true" className="size-4" />}
            aria-label={text.makeDefaultLabel(title)}
            loading={busy === `default:${address.id}`}
            onClick={onDefault}
          >
            {text.makeDefault}
          </Button>
        )}
        <Button
          variant="ghost"
          iconStart={<Trash2 aria-hidden="true" className="size-4" />}
          aria-label={text.removeLabel(title)}
          loading={busy === `remove:${address.id}`}
          onClick={onRemove}
          className="text-danger"
        >
          {text.remove}
        </Button>
      </div>
    </li>
  );
}

function AddressModal({
  open,
  existing,
  text,
  saving,
  onClose,
  onSave,
}: {
  open: boolean;
  existing?: SavedAddress;
  text: PlacesText;
  saving: boolean;
  onClose: () => void;
  onSave: (draft: AddressDraft, existing?: SavedAddress) => void;
}) {
  const [draft, setDraft] = useState<AddressDraft>(() => (existing ? draftFrom(existing) : emptyDraft));
  const [errors, setErrors] = useState<DraftErrors>({});
  const [touched, setTouched] = useState<Partial<Record<DraftKey, boolean>>>({});
  const [attempt, setAttempt] = useState(0);
  const formRef = useRef<HTMLFormElement>(null);
  const formId = existing ? `address-form-${existing.id}` : 'address-form-new';

  useEffect(() => {
    if (attempt === 0) return;
    formRef.current?.querySelector<HTMLInputElement>('[aria-invalid="true"]')?.focus();
  }, [attempt]);

  const change = (key: DraftKey, value: string) => {
    const next = { ...draft, [key]: value };
    setDraft(next);
    if (touched[key] || errors[key]) setErrors((prev) => ({ ...prev, [key]: validateField(key, next, text) }));
  };

  const blur = (key: DraftKey) => {
    setTouched((prev) => ({ ...prev, [key]: true }));
    setErrors((prev) => ({ ...prev, [key]: validateField(key, draft, text) }));
  };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const next = validateDraft(draft, text);
    setErrors(next);
    setTouched(Object.fromEntries(FIELD_ORDER.map((key) => [key, true])));
    if (Object.keys(next).length > 0) {
      setAttempt((n) => n + 1);
      return;
    }
    onSave(draft, existing);
  };

  const count = Object.values(errors).filter(Boolean).length;

  return (
    <Modal
      open={open}
      onClose={onClose}
      title={existing ? text.editTitle : text.newTitle}
      closeLabel={text.close}
      footer={
        <div className="flex flex-wrap justify-end gap-3">
          <Button variant="ghost" onClick={onClose}>
            {text.cancel}
          </Button>
          <Button type="submit" form={formId} loading={saving}>
            {text.save}
          </Button>
        </div>
      }
    >
      <form id={formId} ref={formRef} noValidate onSubmit={submit} className="flex flex-col gap-5">
        {attempt > 0 && count > 0 ? <Banner tone="danger" title={text.errSummary(count)} /> : null}
        <AddressFields draft={draft} errors={errors} text={text} onChange={change} onBlurField={blur} />
      </form>
    </Modal>
  );
}
