import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox } from '@kovan/ds/components/Choice';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Input, Select } from '@kovan/ds/components/Field';
import { Modal } from '@kovan/ds/components/Overlay';
import { useI18n, useText } from '../../i18n/core';
import { amountText, exponent, parseAmount } from '../../lib/money';
import { useAsync } from '../../lib/useAsync';
import { listDeliveryMethods } from '../delivery';
import { canHaveLimit, ROLES } from '../memberships';
import type { CompanyRole, Membership } from '../memberships';
import { changesOf, MAX_LIMIT, MAX_NAME_BYTES, outdatedBy } from '../people';
import type { Outdated, Person } from '../people';
import { peopleText } from '../peopleText';
import type { OrderLimit } from '../quote';
import { useSaveForm } from './Form';
import type { Errors } from './Form';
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

/** One change of one person. It cannot be closed while the change is on its way, so its answer is always told. */
export function PersonDialog({ company, person, label, change, as, onClose, onDone, onOutdated, onUnsure }: PersonDialogProps) {
  const x = useText(peopleText);
  const { moneyIn, locale } = useI18n();
  const [role, setRole] = useState<CompanyRole>(person.role);
  const [name, setName] = useState(person.name ?? '');
  const [unlimited, setUnlimited] = useState(false);
  const [typed, setTyped] = useState(() => (person.limit ? amountText(person.limit.amount, person.limit.currency, locale) : ''));
  const [picked, setPicked] = useState<string>();
  const [finishing, setFinishing] = useState(false);
  // An order is in the currency of its delivery, so those are the currencies a limit can be about.
  const sold = useAsync(async () => (change === 'limit' ? (await listDeliveryMethods()).map((method) => method.currency) : []), [change]);
  const currencies = [...new Set([...(person.limit ? [person.limit.currency] : []), ...(sold.status === 'ready' ? sold.data : [])])];
  const currency = picked ?? currencies[0];
  const minor = currency === undefined ? undefined : parseAmount(typed, currency, locale);
  const example = currency === undefined ? '' : amountText(Math.floor(2000.5 * 10 ** exponent(currency)), currency, locale);
  const limit: OrderLimit | undefined = !unlimited && currency !== undefined && minor !== undefined ? { amount: minor, currency } : undefined;
  const changes = changesOf(company.id, person.userId, as);

  const checks: Record<Change, () => Errors> = {
    role: () => ({ 'person-role': role === person.role ? x.sameRole : undefined }),
    name: () => ({ 'person-name': tooLong(clean(name), MAX_NAME_BYTES) ? x.nameTooLong : undefined }),
    limit: () => ({ 'person-limit': unlimited ? undefined : !limit || limit.amount === 0 ? x.amountInvalid(example) : limit.amount > MAX_LIMIT ? x.amountTooBig(moneyIn(MAX_LIMIT, limit.currency)) : undefined }),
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
  const busy = form.busy || finishing;
  const lost = form.status !== undefined && answerLost(form.status);
  const close = () => {
    if (!busy) onClose();
  };
  const ready = change !== 'limit' || unlimited || currency !== undefined;

  return (
    <Modal
      open
      onClose={close}
      title={{ role: x.changeRoleOf, name: x.changeNameOf, limit: x.changeLimitOf, remove: x.removeOf }[change](label)}
      closeLabel={x.close}
      footer={
        <>
          <Button variant="ghost" disabled={busy} onClick={close}>
            {x.cancel}
          </Button>
          <Button type="submit" form="person-form" variant={change === 'remove' ? 'danger' : 'primary'} loading={busy} disabled={!ready}>
            {change === 'remove' ? x.remove : x.save}
          </Button>
        </>
      }
    >
      <form id="person-form" noValidate onSubmit={(event) => void form.submit(event)}>
        <fieldset disabled={busy} className="flex min-w-0 flex-col gap-4">
          {form.status !== undefined && !finishing && !form.errors['person-name'] && (
            <div ref={form.alert} tabIndex={-1} className="focus-ring rounded-skin">
              <Banner tone="danger" title={lost ? x.unsure : x.notChanged}>
                {lost ? x.unsureBody : form.status === 429 ? x.limited : form.status === 400 ? x.refused : x.failedBody}
              </Banner>
            </div>
          )}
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
          {change === 'limit' && (
            <>
              <Checkbox label={x.withoutLimit} checked={unlimited} onChange={(event) => setUnlimited(event.target.checked)} />
              {!unlimited && currency !== undefined && (
                <>
                  <Input
                    id="person-limit"
                    label={x.amount(currency)}
                    hint={minor ? x.amountMeans(moneyIn(minor, currency)) : x.amountExample(example)}
                    inputMode="decimal"
                    autoComplete="off"
                    value={typed}
                    // A complaint goes as soon as the amount is right.
                    error={form.errors['person-limit'] && checks.limit()['person-limit']}
                    onChange={(event) => setTyped(event.target.value)}
                  />
                  {currencies.length > 1 && <Select label={x.currency} hint={x.currencyHint} value={currency} onChange={(event) => setPicked(event.target.value)} options={currencies.map((one) => ({ value: one, label: one }))} />}
                </>
              )}
              {!unlimited && currency === undefined && sold.status === 'loading' && <Skeleton className="h-16 w-full" label={x.loading} />}
              {!unlimited && currency === undefined && sold.status !== 'loading' && (
                <Banner tone="warning" title={x.noCurrency} action={<Button variant="secondary" size="sm" onClick={sold.reload}>{x.retry}</Button>}>
                  {x.noCurrencyBody}
                </Banner>
              )}
            </>
          )}
          {change === 'remove' && <p>{x.removeBody(label, company.name)}</p>}
        </fieldset>
      </form>
    </Modal>
  );
}
