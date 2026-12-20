import { useState } from 'react';
import type { FormEvent } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Panel, RuleList } from '@kovan/ds/components/Account';
import { Segmented } from '@kovan/ds/components/Choice';
import { Banner } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { Modal, useToast } from '@kovan/ds/components/Overlay';
import { accountApi, useAccount } from '../../api/account';
import type { Profile as ProfileData } from '../../api/contract/account';
import type { Lang } from '../../api/contract/catalog';
import { StateView } from '../../app/StateView';
import { PasswordInput, isEmail, passwordRules } from '../../features/account/auth';
import { FormSkeleton, PageHeader, live, useAction, useCustomerId, useDay } from '../../features/account/shared';
import { useText } from '../../i18n';
import { accountText, authText, settingsText } from '../../i18n/account';
import { useAsync } from '../../lib/useAsync';
import { emit } from '../../state/hood';
import { useSettings } from '../../state/settings';

const isPhone = (value: string) => /^\+?[\d\s-]{9,20}$/.test(value.trim()) && (value.match(/\d/g)?.length ?? 0) >= 9;

type Details = Pick<ProfileData, 'first_name' | 'last_name' | 'email' | 'phone'>;

function DetailsForm({ profile }: { profile: ProfileData }) {
  const p = useText(settingsText).profile;
  const toast = useToast();
  const { busy, run } = useAction();
  const [form, setForm] = useState<Details>({ first_name: profile.first_name, last_name: profile.last_name, email: profile.email, phone: profile.phone });
  const [errors, setErrors] = useState<Partial<Record<keyof Details, string>>>({});
  const dirty = (Object.keys(form) as (keyof Details)[]).some((key) => form[key].trim() !== profile[key]);

  const field = (key: keyof Details) => ({
    value: form[key],
    error: errors[key],
    onChange: (event: { target: { value: string } }) => setForm((f) => ({ ...f, [key]: event.target.value })),
  });

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const next = {
      first_name: form.first_name.trim() === '' ? p.firstNameRequired : undefined,
      email: form.email.trim() === '' ? p.emailRequired : !isEmail(form.email) ? p.emailInvalid : undefined,
      phone: form.phone.trim() !== '' && !isPhone(form.phone) ? p.phoneInvalid : undefined,
    };
    setErrors(next);
    if (next.first_name || next.email || next.phone) return;
    const patch = { first_name: form.first_name.trim(), last_name: form.last_name.trim(), email: form.email.trim(), phone: form.phone.trim() };
    await run('details', () => accountApi.saveProfile(profile.customer_id, patch), () => {
      toast({ tone: 'success', title: p.savedTitle, body: p.savedBody });
      emit({
        name: 'customer.profile_updated',
        plain: { en: 'Your new details went to the platform and on to the ERP contact', pl: 'Nowe dane trafiły na platformę, a z niej do kontaktu w ERP' },
        source: 'shop',
        destination: 'odoo',
        path: ['shop', 'swarog', 'odoo'],
        payload: { customer_id: profile.customer_id, fields: Object.keys(patch).filter((k) => patch[k as keyof Details] !== profile[k as keyof Details]) },
        proposed: true,
      });
    });
  };

  return (
    <form noValidate onSubmit={submit} className="flex flex-col gap-5">
      <div className="grid gap-5 md:grid-cols-2">
        <Input label={p.firstName} autoComplete="given-name" {...field('first_name')} />
        <Input label={p.lastName} autoComplete="family-name" {...field('last_name')} />
        <Input label={p.email} type="email" inputMode="email" autoComplete="email" {...field('email')} />
        <Input label={p.phone} type="tel" inputMode="tel" autoComplete="tel" hint={p.phoneHint} {...field('phone')} />
      </div>
      <div className="flex flex-wrap items-center gap-4">
        <Button type="submit" loading={busy === 'details'} disabled={!dirty}>
          {p.save}
        </Button>
        {!dirty ? <span className="type-small text-muted">{p.noChanges}</span> : null}
      </div>
    </form>
  );
}

function PasswordForm({ profile }: { profile: ProfileData }) {
  const p = useText(settingsText).profile;
  const a = useText(authText);
  const day = useDay();
  const toast = useToast();
  const { busy, run } = useAction();
  const [current, setCurrent] = useState('');
  const [next, setNext] = useState('');
  const [errors, setErrors] = useState<{ current?: string; next?: string }>({});
  const rules = passwordRules(next, profile.email, a);

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const found = {
      current: current === '' ? p.currentRequired : undefined,
      next: !rules.every((r) => r.met) ? a.passwordWeak : next === current ? p.sameAsCurrent : undefined,
    };
    setErrors(found);
    if (found.current || found.next) return;
    await run('password', () => accountApi.changePassword(profile.customer_id, current, next), () => {
      setCurrent('');
      setNext('');
      toast({ tone: 'success', title: p.changedTitle, body: p.changedBody });
      emit({
        name: 'customer.password_changed',
        plain: { en: 'The platform changed the password and signed out other devices', pl: 'Platforma zmieniła hasło i wylogowała inne urządzenia' },
        source: 'shop',
        destination: 'swarog',
        path: ['shop', 'swarog'],
        payload: { customer_id: profile.customer_id, revoke_other_sessions: true },
        proposed: true,
      });
    });
  };

  return (
    <form noValidate onSubmit={submit} className="flex flex-col gap-5">
      <p className="type-small text-muted">{p.passwordLead(day(profile.password_changed_at))}</p>
      <div className="grid gap-5 md:grid-cols-2">
        <PasswordInput label={p.current} autoComplete="current-password" value={current} error={errors.current} onChange={(e) => setCurrent(e.target.value)} />
        <div className="flex flex-col gap-3">
          <PasswordInput label={p.next} autoComplete="new-password" value={next} error={errors.next} onChange={(e) => setNext(e.target.value)} />
          <RuleList label={a.rulesLabel} rules={rules} metLabel={a.met} missingLabel={a.missing} />
        </div>
      </div>
      <div>
        <Button type="submit" variant="secondary" loading={busy === 'password'}>
          {p.change}
        </Button>
      </div>
    </form>
  );
}

function LanguageChoice({ profile }: { profile: ProfileData }) {
  const p = useText(settingsText).profile;
  const lang = useSettings((s) => s.lang);
  const set = useSettings((s) => s.set);
  const toast = useToast();
  const { run } = useAction();
  const change = async (value: Lang) => {
    set({ lang: value });
    await run('language', () => accountApi.saveProfile(profile.customer_id, { language: value }), () => {
      const said = settingsText[value].profile;
      toast({ tone: 'success', title: said.languageSaved, body: said.languageSavedBody });
      emit({
        name: 'customer.language_changed',
        plain: { en: 'The language preference is stored for emails and invoices', pl: 'Preferencja języka zapisana dla e-maili i faktur' },
        source: 'shop',
        destination: 'odoo',
        path: ['shop', 'swarog', 'odoo'],
        payload: { customer_id: profile.customer_id, language: value },
        proposed: true,
      });
    });
  };
  return (
    <div className="flex flex-col gap-3">
      <p className="type-small text-muted">{p.languageLead}</p>
      <Segmented<Lang>
        label={p.languageLabel}
        value={lang}
        onChange={change}
        options={[
          { value: 'pl', label: 'Polski' },
          { value: 'en', label: 'English' },
        ]}
      />
    </div>
  );
}

function DeleteAccount({ customerId }: { customerId: string }) {
  const p = useText(settingsText).profile;
  const x = useText(accountText);
  const toast = useToast();
  const [open, setOpen] = useState(false);
  const confirm = () => {
    setOpen(false);
    toast({ tone: 'info', title: p.deletedTitle, body: p.deletedBody });
    emit({
      name: 'customer.deletion_requested',
      plain: { en: 'A deletion request would go to the platform; nothing was deleted in this demo', pl: 'Prośba o usunięcie trafiłaby na platformę; w tym demo nic nie usunięto' },
      source: 'shop',
      destination: 'swarog',
      path: ['shop', 'swarog'],
      payload: { customer_id: customerId, simulated: true },
      proposed: true,
    });
  };
  return (
    <div className="flex flex-col items-start gap-4">
      <p className="max-w-prose type-small text-muted">{p.dangerLead}</p>
      <Button variant="danger" onClick={() => setOpen(true)}>
        {p.deleteOpen}
      </Button>
      <Modal
        open={open}
        onClose={() => setOpen(false)}
        title={p.deleteTitle}
        closeLabel={x.close}
        footer={
          <div className="flex flex-wrap justify-end gap-3">
            <Button variant="ghost" onClick={() => setOpen(false)}>
              {x.cancel}
            </Button>
            <Button variant="danger" onClick={confirm}>
              {p.deleteConfirm}
            </Button>
          </div>
        }
      >
        <div className="flex flex-col gap-4">
          <p>{p.deleteBody}</p>
          <Banner tone="info" title={p.deleteDemo} />
        </div>
      </Modal>
    </div>
  );
}

export function Profile() {
  const p = useText(settingsText).profile;
  const x = useText(accountText);
  const customerId = useCustomerId();
  const loaded = useAsync(() => accountApi.profile(customerId), [customerId]);
  const state = live(loaded, useAccount((r) => r.records[customerId])?.profile);
  return (
    <div className="flex flex-col gap-8">
      <PageHeader title={p.title} lead={p.lead} />
      <StateView state={state} reload={loaded.reload} skeleton={<FormSkeleton fields={4} label={x.loading} />}>
        {(profile) => (
          <div className="flex flex-col gap-6">
            <Panel title={p.details}>
              <DetailsForm key={customerId} profile={profile} />
            </Panel>
            <Panel title={p.password}>
              <PasswordForm key={customerId} profile={profile} />
            </Panel>
            <Panel title={p.language}>
              <LanguageChoice profile={profile} />
            </Panel>
            <Panel title={p.danger} className="border-danger">
              <DeleteAccount customerId={customerId} />
            </Panel>
          </div>
        )}
      </StateView>
    </div>
  );
}
