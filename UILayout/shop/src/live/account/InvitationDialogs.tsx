import { useState } from 'react';
import { Input, Select } from '@kovan/ds/components/Field';
import { useI18n, useText } from '../../i18n/core';
import type { Lang } from '../../api/contract/catalog';
import { invite, inviteOutdatedBy, laterBy, MAX_EMAIL_BYTES, withdraw } from '../invitations';
import type { Invitation, InviteLater, InviteOutdated } from '../invitations';
import { invitationsText } from '../invitationsText';
import { canHaveLimit, ROLES } from '../memberships';
import type { CompanyRole, Membership } from '../memberships';
import { MAX_NAME_BYTES } from '../people';
import { peopleText, refusedBody } from '../peopleText';
import { useSaveForm } from './Form';
import type { Errors } from './Form';
import { FormDialog } from './FormDialog';
import { LimitFields, useLimitField } from './LimitFields';
import { tooLong } from './pagesText';
import { clean, isOrderEmail } from './rules';
import { answerLost } from './session';

interface DialogProps {
  company: Membership;
  /** The manager who makes the change. */
  as: string;
  onClose: () => void;
  /** Gets the address it was about. */
  onDone: (email: string) => void;
  /** The page is out of date; the dialog waits for it. */
  onOutdated: (why: InviteOutdated, email: string) => void;
  /** Nobody knows whether it was done; the dialog stays. */
  onUnsure: () => void;
}

/** What both changes do with a refusal; `later` is one to be told in the dialog. */
function useRefusal({ onOutdated, onUnsure }: DialogProps, email: string) {
  const [finishing, setFinishing] = useState(false);
  const [later, setLater] = useState<InviteLater>();
  return {
    finishing,
    later,
    refused(status: number, reason: string) {
      setLater(laterBy(reason));
      const why = inviteOutdatedBy(status, reason);
      if (why) {
        setFinishing(true);
        onOutdated(why, email);
      } else if (answerLost(status)) onUnsure();
    },
  };
}

export function InviteDialog(props: DialogProps) {
  const { company, as, onClose, onDone } = props;
  const x = useText(peopleText);
  const y = useText(invitationsText);
  const { lang } = useI18n();
  const [name, setName] = useState('');
  const [typed, setTyped] = useState('');
  const [role, setRole] = useState<CompanyRole>('buyer');
  const [picked, setPicked] = useState<Lang>();
  const field = useLimitField({ asked: canHaveLimit(role), free: true });
  const email = typed.trim();
  const refusal = useRefusal(props, email);
  const form = useSaveForm({
    check: (): Errors => ({
      'invite-name': !clean(name) ? y.nameRequired : tooLong(clean(name), MAX_NAME_BYTES) ? x.nameTooLong : undefined,
      'invite-email': !isOrderEmail(email) || tooLong(email, MAX_EMAIL_BYTES) ? y.emailInvalid : undefined,
      'invite-limit': field.check(),
    }),
    save: () => invite(company.id, { name: clean(name), email, role, limit: field.limit, language: picked ?? lang }, as),
    saved: () => onDone(email),
    refused: (status, reason) => {
      if (status === 400 && /^name\b/.test(reason)) return { 'invite-name': x.nameRefused };
      if (status === 400 && /^email\b/.test(reason)) return { 'invite-email': y.emailRefused };
      refusal.refused(status, reason);
    },
  });
  const { status, errors } = form;
  const lost = status !== undefined && answerLost(status);
  const told = status !== undefined && !refusal.finishing && !errors['invite-name'] && !errors['invite-email'];
  return (
    <FormDialog
      id="invite-form"
      title={y.invite}
      submit={y.invite}
      form={form}
      busy={form.busy || refusal.finishing}
      ready={field.ready}
      problem={told ? { title: lost ? y.unsure : y.notInvited, body: lost ? y.unsureBody : refusal.later ? y.later[refusal.later] : refusedBody(x, status) } : undefined}
      onClose={onClose}
    >
      <Input id="invite-name" label={y.name} hint={y.nameHint} autoComplete="off" value={name} error={errors['invite-name']} onChange={(event) => setName(event.target.value)} />
      <Input id="invite-email" type="email" label={y.email} hint={y.emailHint} autoComplete="off" value={typed} error={errors['invite-email']} onChange={(event) => setTyped(event.target.value)} />
      <Select label={x.newRole} hint={x.roleHelp[role]} value={role} onChange={(event) => setRole(event.target.value as CompanyRole)} options={ROLES.map((one) => ({ value: one, label: x.roles[one] }))} />
      {canHaveLimit(role) && <LimitFields id="invite-limit" field={field} error={errors['invite-limit']} />}
      <Select label={y.language} value={picked ?? lang} onChange={(event) => setPicked(event.target.value as Lang)} options={(['pl', 'en'] as const).map((one) => ({ value: one, label: y.languages[one] }))} />
    </FormDialog>
  );
}

export function WithdrawDialog({ invitation, ...props }: DialogProps & { invitation: Invitation }) {
  const { company, as, onClose, onDone } = props;
  const x = useText(peopleText);
  const y = useText(invitationsText);
  const { id, email } = invitation;
  const refusal = useRefusal(props, email);
  const form = useSaveForm({ check: () => ({}), save: () => withdraw(company.id, id, as), saved: () => onDone(email), refused: refusal.refused });
  const { status } = form;
  const lost = status !== undefined && answerLost(status);
  return (
    <FormDialog
      id="withdraw-form"
      title={y.withdrawOf(email)}
      submit={y.withdraw}
      danger
      form={form}
      busy={form.busy || refusal.finishing}
      problem={status === undefined || refusal.finishing ? undefined : { title: lost ? x.unsure : x.notChanged, body: lost ? x.unsureBody : refusedBody(x, status) }}
      onClose={onClose}
    >
      <p className="break-words">{y.withdrawBody(email, company.name)}</p>
    </FormDialog>
  );
}
