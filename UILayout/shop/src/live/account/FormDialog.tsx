import type { ReactNode } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { Modal } from '@kovan/ds/components/Overlay';
import { useText } from '../../i18n/core';
import { peopleText } from '../peopleText';
import type { useSaveForm } from './Form';

interface FormDialogProps {
  /** Of the form. */
  id: string;
  title: string;
  submit: string;
  danger?: boolean;
  form: ReturnType<typeof useSaveForm>;
  /** The change is on its way, or the page is being brought up to date after it. */
  busy: boolean;
  ready?: boolean;
  /** Why nothing came of the last press. */
  problem?: { title: string; body: string };
  onClose: () => void;
  children: ReactNode;
}

/** A change made in a dialog. It cannot be closed while the change is on its way, so its answer is always told. */
export function FormDialog({ id, title, submit, danger = false, form, busy, ready = true, problem, onClose, children }: FormDialogProps) {
  const x = useText(peopleText);
  const close = () => {
    if (!busy) onClose();
  };
  return (
    <Modal
      open
      onClose={close}
      title={title}
      closeLabel={x.close}
      footer={
        <>
          <Button variant="ghost" disabled={busy} onClick={close}>
            {x.cancel}
          </Button>
          <Button type="submit" form={id} variant={danger ? 'danger' : 'primary'} loading={busy} disabled={!ready}>
            {submit}
          </Button>
        </>
      }
    >
      <form id={id} noValidate onSubmit={(event) => void form.submit(event)}>
        <fieldset disabled={busy} className="flex min-w-0 flex-col gap-4">
          {problem && (
            <div ref={form.alert} tabIndex={-1} className="focus-ring rounded-skin">
              <Banner tone="danger" title={problem.title}>
                {problem.body}
              </Banner>
            </div>
          )}
          {children}
        </fieldset>
      </form>
    </Modal>
  );
}
