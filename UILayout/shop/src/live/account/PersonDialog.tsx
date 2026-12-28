import { useState } from 'react';
import { Input, Select } from '@kovan/ds/components/Field';
import { useI18n, useText } from '../../i18n/core';
import { canHaveLimit, ROLES } from '../memberships';
import type { CompanyRole, Membership } from '../memberships';
import { changesOf, MAX_NAME_BYTES, outdatedBy } from '../people';
import type { Outdated, Person } from '../people';
import { peopleText, refusedBody } from '../peopleText';
import { useSaveForm } from './Form';
import type { Errors } from './Form';
import { FormDialog } from './FormDialog';
import { LimitFields, useLimitField } from './LimitFields';
import { tooLong } from './pagesText';
import { clean } from './rules';
import { answerLost } from './session';

export type Change = 'role' | 'name' | 'limit' | 'remove';

interface PersonDialogProps {
  company: Membership;
  person: Person;
  label: string;
  change: Change;
  /** The manager who makes the change. */
  as: string;
  onClose: () => void;
  /** Gets what was done, in words. */
  onDone: (said: string) => void;
  /** The change cannot be made any more; the dialog waits for it. */
  onOutdated: (why: Outdated) => Promise<void>;
  /** Nobody knows whether the change was made; the dialog stays. */
  onUnsure: () => void;
}

/** One change of one person. */
export function PersonDialog({ company, person, label, change, as, onClose, onDone, onOutdated, onUnsure }: PersonDialogProps) {
  const x = useText(peopleText);
  const { moneyIn } = useI18n();
  const [role, setRole] = useState<CompanyRole>(person.role);
  const [name, setName] = useState(person.name ?? '');
  const [finishing, setFinishing] = useState(false);
  const field = useLimitField({ held: person.limit, asked: change === 'limit', free: false });
  const { limit } = field;
  const changes = changesOf(company.id, person.userId, as);

  const checks: Record<Change, () => Errors> = {
    role: () => ({ 'person-role': role === person.role ? x.sameRole : undefined }),
    name: () => ({ 'person-name': tooLong(clean(name), MAX_NAME_BYTES) ? x.nameTooLong : undefined }),
    limit: () => ({ 'person-limit': field.check() }),
    remove: () => ({}),
  };
  const saves: Record<Change, () => Promise<unknown>> = {
    role: () => changes.role(role),
    name: () => changes.name(clean(name)),
    limit: () => changes.limit(limit),
    remove: () => changes.remove(),
  };
  const said: Record<Change, () => string> = {
    role: () => x.roleDone(label, x.roles[role]),
    name: () => (clean(name) ? x.nameDone(clean(name)) : x.nameGone(label)),
    limit: () => (limit ? x.limitDone(label, moneyIn(limit.amount, limit.currency)) : x.limitGone(label)),
    remove: () => x.removed(label, company.name),
  };
  const form = useSaveForm({
    check: checks[change],
    save: saves[change],
    saved: () => onDone(said[change]()),
    refused: (status, reason) => {
      const why = outdatedBy(status, reason);
      if (why) {
        setFinishing(true);
        void onOutdated(why);
      } else if (answerLost(status)) onUnsure();
      else if (status === 400 && change === 'name') return { 'person-name': x.nameRefused };
    },
  });
  const lost = form.status !== undefined && answerLost(form.status);
  return (
    <FormDialog
      id="person-form"
      title={{ role: x.changeRoleOf, name: x.changeNameOf, limit: x.changeLimitOf, remove: x.removeOf }[change](label)}
      submit={change === 'remove' ? x.remove : x.save}
      danger={change === 'remove'}
      form={form}
      busy={form.busy || finishing}
      ready={field.ready}
      problem={form.status === undefined || finishing || form.errors['person-name'] ? undefined : { title: lost ? x.unsure : x.notChanged, body: lost ? x.unsureBody : refusedBody(x, form.status) }}
      onClose={onClose}
    >
      {change === 'role' && (
        <>
          <Select
            id="person-role"
            label={x.newRole}
            hint={x.roleHelp[role]}
            error={form.errors['person-role']}
            value={role}
            onChange={(event) => setRole(event.target.value as CompanyRole)}
            options={ROLES.map((one) => ({ value: one, label: x.roles[one] }))}
          />
          {person.limit && !canHaveLimit(role) && <p className="type-small text-muted">{x.losesLimit}</p>}
        </>
      )}
      {change === 'name' && <Input id="person-name" label={x.newName} hint={x.nameHint} autoComplete="off" value={name} error={form.errors['person-name']} onChange={(event) => setName(event.target.value)} />}
      {change === 'limit' && <LimitFields id="person-limit" field={field} error={form.errors['person-limit']} />}
      {change === 'remove' && <p>{x.removeBody(label, company.name)}</p>}
    </FormDialog>
  );
}
