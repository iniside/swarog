/** Where the link of an invitation mail leads: what it is for, the way through sign-in and back, and accepting it. */
import { useEffect, useRef, useState } from 'react';
import { useNavigate } from 'react-router';
import { CompanyCard, RoleBadge } from '@kovan/ds/components/Business';
import { Button } from '@kovan/ds/components/Button';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { useI18n, useText } from '../../i18n/core';
import { ApiError } from '../../api/error';
import { useAsync } from '../../lib/useAsync';
import { VerifyAddress } from '../AlertParts';
import { invitationPageText, refusalBody } from '../invitationPageText';
import { accept, acceptRefusal, isOver, lookAt } from '../invitations';
import type { Accepted, AcceptRefusal, Offer } from '../invitations';
import { companyPage, loadMemberships } from '../memberships';
import { peopleText } from '../peopleText';
import { useSaveForm } from './Form';
import { signOutForAnotherAccount } from './invitationLink';
import { forgetMailLink, useMailLink } from './mailLink';
import { Go, MailPage, Outcome, WithAccounts } from './MailPage';
import { answerLost, session, useAccount } from './session';
import { SignOutButton, useSignOut } from './SignOut';
import { accountText } from './text';

/** The way through sign-in leads back here; the link itself is never in it. */
const BACK = { from: '/invitation' };

export function InvitationPage() {
  const link = useMailLink('invitation');
  return (
    <WithAccounts>
      <Invitation key={link.turn} turn={link.turn} token={link.token} />
    </WithAccounts>
  );
}

function Invitation({ token, turn }: { token?: string; turn: number }) {
  const x = useText(invitationPageText);
  const text = useText(accountText);
  const { status, userId } = useAccount();
  const [ended, setEnded] = useState<'over' | 'accepted'>();
  const end = (how: 'over' | 'accepted') => {
    setEnded(how);
    forgetMailLink('invitation', turn);
  };
  const offer = useAsync(async () => {
    if (token === undefined) return undefined;
    try {
      return await lookAt(token);
    } catch (error) {
      if (error instanceof ApiError && isOver(error.reason)) end('over');
      throw error;
    }
  }, [token]);

  if (ended === 'over') {
    return (
      <Outcome title={x.over} body={x.overBody}>
        {status === 'signedIn' && <Go to="/account/company">{x.toCompany}</Go>}
        <Go to="/" quiet>
          {x.toShop}
        </Go>
      </Outcome>
    );
  }
  if (ended === undefined && token === undefined) {
    return (
      <Outcome title={x.reopen} body={x.reopenBody}>
        <Go to="/">{x.toShop}</Go>
      </Outcome>
    );
  }
  if (ended === 'accepted' || status === 'checking' || offer.status === 'loading') return <Skeleton className="h-64 w-full" label={x.loading} />;
  return (
    <MailPage title={x.title} lead={x.lead}>
      {offer.status === 'ready' && offer.data ? (
        <Offered offer={offer.data} />
      ) : (
        <Banner tone="danger" title={x.failed} action={<Button variant="secondary" onClick={offer.reload}>{x.retry}</Button>}>
          {refusalBody(x, offer.status === 'error' && offer.error instanceof ApiError ? offer.error.status : undefined)}
        </Banner>
      )}
      {status === 'unreachable' && (
        <Banner tone="danger" title={text.down} action={<Button variant="secondary" onClick={() => void session.retry()}>{text.retry}</Button>}>
          {text.downBody}
        </Banner>
      )}
      {status === 'signedOut' && (
        <>
          <p>{x.account}</p>
          <div className="flex flex-wrap gap-3">
            <Go to="/signin" state={BACK}>
              {x.signIn}
            </Go>
            <Go to="/register" state={BACK} quiet>
              {x.register}
            </Go>
          </div>
        </>
      )}
      {status === 'signedIn' && offer.status === 'ready' && <Accept key={userId} token={token!} userId={userId} end={end} />}
    </MailPage>
  );
}

function Offered({ offer: { company, role, expiresAt } }: { offer: Offer }) {
  const x = useText(invitationPageText);
  const { roles, roleHelp } = useText(peopleText);
  const { date } = useI18n();
  return (
    <CompanyCard
      name={company}
      badge={<RoleBadge role={role} label={roles[role]} />}
      facts={[{ label: x.role, value: roleHelp[role] }, ...(Number.isNaN(expiresAt) ? [] : [{ label: x.expires, value: date(expiresAt) }])]}
    />
  );
}

function Accept({ token, userId, end }: { token: string; userId: string; end: (how: 'over' | 'accepted') => void }) {
  const x = useText(invitationPageText);
  const { roles } = useText(peopleText);
  const toast = useToast();
  const navigate = useNavigate();
  const { verified } = useAccount();
  const change = useSignOut(signOutForAnotherAccount);
  /** With how many verifications this tab knew of when it was refused: a later one answers a refusal for the address. */
  const [refusal, setRefusal] = useState<{ why?: AcceptRefusal; verified?: number }>({});
  const accepted = useRef<Accepted>(undefined);
  const here = useRef(true);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);
  const form = useSaveForm({
    check: () => ({}),
    save: async () => {
      accepted.current = await accept(token, userId);
      // First, so the page of the company finds it.
      await loadMemberships();
    },
    saved: () => {
      // Whoever is signed in by now did not accept anything.
      if (session.state.getState().userId !== userId) return;
      const { companyId, company, role, joined } = accepted.current!;
      end('accepted');
      toast(joined ? { tone: 'success', title: x.joined(company), body: x.joinedBody(roles[role]) } : { tone: 'info', title: x.already(company), body: x.alreadyBody(roles[role]) });
      if (here.current) void navigate(companyPage(companyId), { replace: true });
    },
    refused: (_status, reason) => {
      if (isOver(reason)) end('over');
      else setRefusal({ why: acceptRefusal(reason), verified });
    },
  });
  const lost = form.status !== undefined && answerLost(form.status);
  const told = form.status !== undefined && !(refusal.why === 'notVerified' && refusal.verified !== verified);
  return (
    <form onSubmit={(event) => void form.submit(event)} className="flex flex-col items-start gap-4">
      {told && (
        <div ref={form.alert} tabIndex={-1} className="focus-ring self-stretch rounded-skin">
          <Banner tone="danger" title={lost ? x.unsure : x.notAccepted}>
            {lost ? x.unsureBody : refusal.why ? x.refused[refusal.why] : refusalBody(x, form.status)}
          </Banner>
        </div>
      )}
      <VerifyAddress user={userId} words={x.verify} />
      <Button type="submit" loading={form.busy} disabled={change.busy}>
        {x.accept}
      </Button>
      <SignOutButton {...change} label={x.another} />
    </form>
  );
}
