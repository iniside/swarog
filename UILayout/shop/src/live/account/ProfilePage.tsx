import { useEffect, useRef, useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Input, Select } from '@kovan/ds/components/Field';
import { StateView } from '../../app/StateView';
import { useText } from '../../i18n/core';
import { useAsync } from '../../lib/useAsync';
import { EmailStatus } from './EmailStatus';
import { useSaveForm } from './Form';
import { pagesText, refusalBody, tooLong } from './pagesText';
import { loadProfile, saveProfile } from './profile';
import type { Details, Profile } from './profile';
import { clean, isAddress } from './rules';
import { useAccount } from './session';
import type { AccountState } from './session';

/** What the customer changed since `before` stays; every other field shows what the server holds. */
const merge = (now: Details, before: Details, held: Details) =>
  Object.fromEntries(Object.entries(held).map(([key, value]) => [key, now[key as keyof Details] === before[key as keyof Details] ? value : now[key as keyof Details]])) as unknown as Details;

export function ProfilePage() {
  const text = useText(pagesText);
  const { verified, renewed } = useAccount();
  // With what this tab knew when the read began: the form reads again when that has changed meanwhile.
  const profile = useAsync(async () => ({ asked: { verified, renewed }, loaded: await loadProfile() }), []);
  return (
    <>
      <div className="flex flex-col gap-2">
        <h1 className="type-display-lg">{text.profile}</h1>
        <p className="text-muted">{text.profileLead}</p>
      </div>
      <StateView state={profile} reload={profile.reload} skeleton={<Skeleton className="h-64 w-full max-w-xl" label={text.loading} />}>
        {(read) => <ProfileForm {...read} />}
      </StateView>
    </>
  );
}

function ProfileForm({ asked, loaded }: { asked: Pick<AccountState, 'verified' | 'renewed'>; loaded: Profile }) {
  const text = useText(pagesText);
  const [details, setDetails] = useState(loaded.details);
  const [done, setDone] = useState(false);
  // What the server holds about the address, which may differ from what is typed.
  const [email, setEmail] = useState({ address: loaded.details.contact_email, verified: loaded.verified });
  const [readOnly, setReadOnly] = useState(loaded.emailReadOnly);
  const newest = useRef(0);
  /** What the server was last known to hold. */
  const base = useRef(loaded.details);
  /** `sent` is the form as a save took it. */
  const take = (turn: number, held: Profile, sent = base.current) => {
    if (turn !== newest.current) return;
    base.current = held.details;
    setEmail({ address: held.details.contact_email, verified: held.verified });
    setReadOnly(held.emailReadOnly);
    setDetails((now) => ({ ...merge(now, sent, held.details), ...(held.emailReadOnly && { contact_email: held.details.contact_email }) }));
  };
  /** A failed read leaves what is shown. */
  const reread = () => {
    const turn = ++newest.current;
    void loadProfile().then(
      (held) => take(turn, held),
      () => {},
    );
  };
  const { verified, renewed } = useAccount();
  const seen = useRef(asked);
  useEffect(() => {
    if (seen.current.verified === verified && seen.current.renewed === renewed) return;
    seen.current = { verified, renewed };
    reread();
  }, [verified, renewed]);
  // Whether anything was typed since the save that is on its way.
  const typed = useRef(false);
  const change = (key: keyof Details) => (event: { target: { value: string } }) => {
    typed.current = true;
    setDone(false);
    setDetails((now) => ({ ...now, [key]: event.target.value }));
  };

  const cleaned = (): Details => ({
    ...details,
    contact_email: readOnly ? details.contact_email : clean(details.contact_email),
    first_name: clean(details.first_name),
    last_name: clean(details.last_name),
    phone: clean(details.phone),
  });

  const form = useSaveForm({
    check: () => {
      setDone(false);
      const to = cleaned();
      return {
        first_name: tooLong(to.first_name, 100) ? text.tooLong : undefined,
        last_name: tooLong(to.last_name, 100) ? text.tooLong : undefined,
        contact_email: !readOnly && to.contact_email && !isAddress(to.contact_email) ? text.emailInvalid : undefined,
        phone: tooLong(to.phone, 32) ? text.tooLong : /^[0-9 +\-./()]*$/.test(to.phone) ? undefined : text.phoneInvalid,
      };
    },
    save: async () => {
      const sent = details;
      typed.current = false;
      const turn = ++newest.current;
      take(turn, await saveProfile(cleaned()), sent);
    },
    saved: () => setDone(!typed.current),
    // The server's words name the field first.
    refused: (status, reason) => {
      if (status !== 400) return;
      const long = reason.endsWith('too long');
      if (reason.startsWith('phone')) return { phone: long ? text.tooLong : text.phoneInvalid };
      if (reason.startsWith('contact email') && !readOnly) return { contact_email: long ? text.tooLong : text.emailInvalid };
      if (reason.startsWith('first name')) return { first_name: long ? text.tooLong : text.rejectedBody };
      if (reason.startsWith('last name')) return { last_name: long ? text.tooLong : text.rejectedBody };
    },
  });

  return (
    <form noValidate onSubmit={(event) => void form.submit(event)} className="flex max-w-xl flex-col gap-4">
      {form.status !== undefined && (
        <div ref={form.alert} tabIndex={-1} className="focus-ring rounded-skin">
          <Banner tone="danger" title={text.profileFailed}>
            {refusalBody(text, form.status)}
          </Banner>
        </div>
      )}
      <div className="grid gap-4 sm:grid-cols-2">
        <Input id="first_name" autoComplete="given-name" label={text.firstName} value={details.first_name} error={form.errors.first_name} onChange={change('first_name')} />
        <Input id="last_name" autoComplete="family-name" label={text.lastName} value={details.last_name} error={form.errors.last_name} onChange={change('last_name')} />
      </div>
      <Input
        id="contact_email"
        type="email"
        autoComplete="email"
        label={text.contactEmail}
        readOnly={readOnly}
        hint={readOnly ? text.signInEmail : undefined}
        value={details.contact_email}
        error={form.errors.contact_email}
        onChange={change('contact_email')}
      />
      {email.address && <EmailStatus key={email.address} email={email.address} verified={email.verified} reread={reread} />}
      <Input id="phone" type="tel" autoComplete="tel" label={text.phone} hint={text.phoneHint} value={details.phone} error={form.errors.phone} onChange={change('phone')} />
      <Select
        id="language"
        label={text.language}
        value={details.language}
        onChange={change('language')}
        options={[
          { value: '', label: text.notSet },
          { value: 'pl', label: 'Polski' },
          { value: 'en', label: 'English' },
        ]}
      />
      <Button type="submit" loading={form.busy} className="self-start">
        {text.save}
      </Button>
      <p role="status" className="text-success">
        {done ? text.profileSaved : ''}
      </p>
    </form>
  );
}
