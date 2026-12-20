import { useId, useState } from 'react';
import type { FormEvent } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { RoleBadge } from '@kovan/ds/components/Business';
import { Input, Select } from '@kovan/ds/components/Field';
import { Skeleton, StatusPill } from '@kovan/ds/components/Feedback';
import type { Tone } from '@kovan/ds/components/Feedback';
import { Modal, useToast } from '@kovan/ds/components/Overlay';
import { DataTable } from '@kovan/ds/components/Structure';
import type { Column } from '@kovan/ds/components/Structure';
import { Icon } from '@kovan/ds/icons';
import { b2b, useB2b } from '../../api/b2b';
import type { CompanyRole, CompanyUser, UserStatus } from '../../api/contract/b2b';
import { ApiError } from '../../api/mock/control';
import { Empty, StateView } from '../../app/StateView';
import { moreText } from '../../features/b2b/moreText';
import { b2bText } from '../../i18n/b2b';
import { useText, useT } from '../../i18n';
import { useAsync } from '../../lib/useAsync';
import { emit } from '../../state/hood';
import { useSession } from '../../state/session';

const ROLES: CompanyRole[] = ['manager', 'buyer', 'accountant'];
const statusTone: Record<UserStatus, Tone> = { active: 'success', invited: 'info', deactivated: 'neutral' };
const EMAIL = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;

function parseLimit(raw: string): number | undefined {
  const value = raw.trim().replace(/\s/g, '');
  if (!/^\d+$/.test(value)) return undefined;
  const n = Number(value);
  return n > 0 ? n * 100 : undefined;
}

function report(name: string, en: string, pl: string, payload: unknown) {
  emit({ name, plain: { en, pl }, source: 'shop', destination: 'swarog', path: ['shop', 'swarog'], payload, proposed: true });
}

function UsersSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="flex flex-col gap-3">
      {Array.from({ length: 5 }, (_, i) => (
        <Skeleton key={i} className="h-14 w-full" />
      ))}
    </div>
  );
}

function LimitModal({ user, onClose }: { user: CompanyUser; onClose: () => void }) {
  const text = useText(b2bText);
  const x = text.users;
  const { t, money } = useT();
  const toast = useToast();
  const formId = useId();
  const [raw, setRaw] = useState(user.spending_limit ? String(user.spending_limit / 100) : '');
  const [error, setError] = useState<string>();
  const [busy, setBusy] = useState(false);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const limit = parseLimit(raw);
    if (limit === undefined) return setError(x.errLimit);
    setBusy(true);
    try {
      await b2b.updateUser(user.id, { spending_limit: limit });
      report('b2b.user_limit_changed', 'The manager changed a buyer’s spending limit', 'Kierownik zmienił limit wydatków osoby kupującej', { user_id: user.id, spending_limit: limit, previous: user.spending_limit ?? null });
      toast({ tone: 'success', title: x.limitSaved(user.name, money(limit)) });
      onClose();
    } catch {
      setBusy(false);
      toast({ tone: 'danger', title: x.failed });
    }
  };
  return (
    <Modal
      open
      onClose={onClose}
      title={x.editLimitFor(user.name)}
      closeLabel={t.common.close}
      footer={
        <div className="flex flex-wrap justify-end gap-2">
          <Button variant="ghost" onClick={onClose}>
            {text.cancel}
          </Button>
          <Button type="submit" form={formId} loading={busy}>
            {text.save}
          </Button>
        </div>
      }
    >
      <form id={formId} onSubmit={submit} noValidate className="flex flex-col gap-4">
        <Input label={x.limitLabel} hint={x.limitHint} error={error} inputMode="numeric" autoComplete="off" value={raw} onChange={(e) => { setRaw(e.target.value); setError(undefined); }} />
      </form>
    </Modal>
  );
}

interface InviteErrors { name?: string; email?: string; limit?: string }

function InviteModal({ open, onClose, onInvited }: { open: boolean; onClose: () => void; onInvited: () => void }) {
  const text = useText(b2bText);
  const x = text.users;
  const more = useText(moreText).users;
  const { t } = useT();
  const toast = useToast();
  const formId = useId();
  const [name, setName] = useState('');
  const [email, setEmail] = useState('');
  const [role, setRole] = useState<CompanyRole>('buyer');
  const [limit, setLimit] = useState('2000');
  const [errors, setErrors] = useState<InviteErrors>({});
  const [busy, setBusy] = useState(false);
  const close = () => {
    setErrors({});
    onClose();
  };
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const next: InviteErrors = {};
    const mail = email.trim().toLowerCase();
    if (name.trim() === '') next.name = x.errName;
    if (!EMAIL.test(mail)) next.email = x.errEmail;
    else if (useB2b.getState().users.some((u) => u.email.toLowerCase() === mail)) next.email = x.errTaken;
    const spending = role === 'buyer' ? parseLimit(limit) : undefined;
    if (role === 'buyer' && spending === undefined) next.limit = x.errLimit;
    setErrors(next);
    if (Object.keys(next).length > 0) return;
    setBusy(true);
    try {
      const user = await b2b.invite({ name, email: mail, role, spending_limit: spending });
      report('b2b.user_invited', 'The platform created an invitation for a new company user', 'Platforma utworzyła zaproszenie dla nowej osoby w firmie', { user_id: user.id, role, spending_limit: spending ?? null, status: 'invited' });
      toast({ tone: 'success', title: x.invited(user.name), body: x.invitedBody });
      setName('');
      setEmail('');
      setRole('buyer');
      setLimit('2000');
      onInvited();
      close();
    } catch (error) {
      if (error instanceof ApiError && error.kind === 'Conflict') setErrors({ email: x.errTaken });
      else toast({ tone: 'danger', title: x.failed });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Modal
      open={open}
      onClose={close}
      title={x.invite}
      closeLabel={t.common.close}
      footer={
        <div className="flex flex-wrap justify-end gap-2">
          <Button variant="ghost" onClick={close}>
            {text.cancel}
          </Button>
          <Button type="submit" form={formId} loading={busy}>
            {x.send}
          </Button>
        </div>
      }
    >
      <form id={formId} onSubmit={submit} noValidate className="flex flex-col gap-4">
        <p className="type-small text-muted">{x.inviteLead}</p>
        <Input label={x.fullName} autoComplete="off" value={name} error={errors.name} onChange={(e) => setName(e.target.value)} />
        <Input label={x.workEmail} type="email" autoComplete="off" value={email} error={errors.email} onChange={(e) => setEmail(e.target.value)} />
        <Select label={more.inviteRole} hint={text.roleHelp[role]} value={role} onChange={(e) => setRole(e.target.value as CompanyRole)} options={ROLES.map((r) => ({ value: r, label: text.roles[r] }))} />
        {role === 'buyer' ? (
          <Input label={x.limitLabel} hint={x.limitHint} inputMode="numeric" autoComplete="off" value={limit} error={errors.limit} onChange={(e) => setLimit(e.target.value)} />
        ) : (
          <p className="type-caption text-muted">{more.inviteLimitNote}</p>
        )}
      </form>
    </Modal>
  );
}

function UserTable({ users }: { users: CompanyUser[] }) {
  const text = useText(b2bText);
  const x = text.users;
  const more = useText(moreText).users;
  const { money } = useT();
  const toast = useToast();
  const selfId = useSession((s) => s.customer?.id);
  const [busy, setBusy] = useState<string>();
  const [editing, setEditing] = useState<CompanyUser>();

  const run = async (user: CompanyUser, work: () => Promise<unknown>) => {
    setBusy(user.id);
    try {
      await work();
      return true;
    } catch {
      toast({ tone: 'danger', title: x.failed });
      return false;
    } finally {
      setBusy(undefined);
    }
  };

  const changeRole = (user: CompanyUser, role: CompanyRole) =>
    run(user, async () => {
      await b2b.updateUser(user.id, { role });
      report('b2b.user_role_changed', 'The manager changed a user’s role in the company', 'Kierownik zmienił rolę osoby w firmie', { user_id: user.id, role, previous: user.role });
      toast({ tone: 'success', title: x.roleChanged(user.name, text.roles[role]) });
    });

  const setStatus = (user: CompanyUser, status: UserStatus, undoable: boolean) =>
    run(user, async () => {
      await b2b.updateUser(user.id, { status });
      const off = status === 'deactivated';
      report(off ? 'b2b.user_deactivated' : 'b2b.user_reactivated', off ? 'The platform blocked a company user from buying' : 'The platform let a company user buy again', off ? 'Platforma zablokowała zakupy osobie z firmy' : 'Platforma przywróciła zakupy osobie z firmy', { user_id: user.id, status, previous: user.status });
      toast({
        tone: off ? 'warning' : 'success',
        title: off ? x.deactivated(user.name) : x.reactivated(user.name),
        actionLabel: undoable ? x.undo : undefined,
        onAction: undoable ? () => void setStatus({ ...user, status }, user.status, false) : undefined,
      });
    });

  const columns: Column<CompanyUser>[] = [
    {
      key: 'name',
      header: x.name,
      sort: (a, b) => a.name.localeCompare(b.name),
      cell: (u) => (
        <span className="flex flex-col">
          <span className="type-body font-semibold">
            {u.name}
            {u.id === selfId ? <span className="type-caption font-normal text-muted"> ({x.you})</span> : null}
          </span>
          <span className="type-caption break-all text-muted">{u.email}</span>
        </span>
      ),
    },
    {
      key: 'role',
      header: x.role,
      sort: (a, b) => a.role.localeCompare(b.role),
      cell: (u) =>
        u.id === selfId ? (
          <RoleBadge role={u.role} label={text.roles[u.role]} />
        ) : (
          <div className="flex flex-col items-start gap-2">
            <RoleBadge role={u.role} label={text.roles[u.role]} />
            <Select label={x.roleFor(u.name)} hideLabel value={u.role} disabled={busy === u.id || u.status === 'deactivated'} onChange={(e) => void changeRole(u, e.target.value as CompanyRole)} options={ROLES.map((r) => ({ value: r, label: text.roles[r] }))} />
          </div>
        ),
    },
    {
      key: 'limit',
      header: x.limit,
      align: 'right',
      sort: (a, b) => (a.spending_limit ?? -1) - (b.spending_limit ?? -1),
      cell: (u) =>
        u.role !== 'buyer' ? (
          <span className="type-small text-muted">{x.noLimit}</span>
        ) : (
          <span className="flex flex-col items-end gap-1">
            <span className="type-body tabular-nums">{u.spending_limit !== undefined ? text.net(money(u.spending_limit)) : more.limitNone}</span>
            <Button variant="ghost" size="sm" aria-label={more.editLimitAria(u.name)} disabled={busy === u.id || u.status === 'deactivated'} onClick={() => setEditing(u)}>
              {x.editLimit}
            </Button>
          </span>
        ),
    },
    {
      key: 'status',
      header: x.status,
      sort: (a, b) => a.status.localeCompare(b.status),
      cell: (u) => <StatusPill tone={statusTone[u.status]} label={x.statuses[u.status]} />,
    },
    {
      key: 'actions',
      header: x.actions,
      align: 'right',
      cell: (u) =>
        u.id === selfId ? (
          <span className="type-caption text-muted">{x.you}</span>
        ) : u.status === 'deactivated' ? (
          <Button variant="secondary" size="sm" aria-label={more.reactivateFor(u.name)} loading={busy === u.id} onClick={() => void setStatus(u, 'active', true)}>
            {x.reactivate}
          </Button>
        ) : (
          <Button variant="danger" size="sm" aria-label={more.deactivateFor(u.name)} loading={busy === u.id} onClick={() => void setStatus(u, 'deactivated', true)}>
            {x.deactivate}
          </Button>
        ),
    },
  ];

  return (
    <>
      <DataTable columns={columns} rows={users} rowKey={(u) => u.id} caption={x.caption} />
      {selfId && users.some((u) => u.id === selfId) ? <p className="type-caption text-muted">{x.self}</p> : null}
      {editing ? <LimitModal key={editing.id} user={editing} onClose={() => setEditing(undefined)} /> : null}
    </>
  );
}

export function Users() {
  const x = useText(b2bText).users;
  const more = useText(moreText).users;
  const state = useAsync(() => b2b.users(), []);
  const live = useB2b((s) => s.users);
  const [inviting, setInviting] = useState(false);
  const [touched, setTouched] = useState(false);
  const inviteButton = (
    <Button onClick={() => setInviting(true)} iconStart={<Icon name="plus" size="sm" />}>
      {x.invite}
    </Button>
  );
  return (
    <div className="flex flex-col gap-8">
      <header className="flex flex-wrap items-end justify-between gap-4">
        <div className="flex max-w-3xl flex-col gap-2">
          <h1 className="type-display-xl">{x.title}</h1>
          <p className="type-body-lg text-muted">{x.lead}</p>
        </div>
        {inviteButton}
      </header>
      <StateView state={state} reload={state.reload} skeleton={<UsersSkeleton />}>
        {(loaded) => {
          const rows = loaded.length === 0 && !touched ? [] : live;
          if (rows.length === 0) return <Empty title={x.empty} body={x.emptyBody} action={inviteButton} />;
          return (
            <section className="flex flex-col gap-4">
              <p className="type-small text-muted" aria-live="polite">
                {more.summary(rows.length, rows.filter((u) => u.status === 'invited').length)}
              </p>
              <UserTable users={rows} />
            </section>
          );
        }}
      </StateView>
      <InviteModal open={inviting} onClose={() => setInviting(false)} onInvited={() => setTouched(true)} />
    </div>
  );
}
