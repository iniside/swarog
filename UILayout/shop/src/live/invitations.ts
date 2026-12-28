/** The invitations of a company: the open ones for its managers, and one for whoever holds its link (`api/companies`: `Buyer`). */
import { useCallback } from 'react';
import type { Lang } from '../api/contract/catalog';
import { send } from './account/api';
import { connect } from './client';
import { readRole } from './memberships';
import type { CompanyRole } from './memberships';
import { outdatedBy } from './people';
import { fields, malformed, readLimit, refusalWord } from './quote';
import type { OrderLimit } from './quote';
import { useMemberRead } from './useMemberRead';

export interface Invitation {
  id: string;
  name: string;
  email: string;
  role: CompanyRole;
  limit?: OrderLimit;
  /** The user id of the manager who sent it; it lets nobody in once they are no manager. */
  invitedBy: string;
  /** Milliseconds since the epoch. */
  expiresAt: number;
}

/** What a manager types. */
export interface Invited extends Pick<Invitation, 'name' | 'email' | 'role' | 'limit'> {
  /** Of the mail. */
  language: Lang;
}

export interface Offer {
  company: string;
  role: CompanyRole;
  /** Milliseconds since the epoch. */
  expiresAt: number;
}

/** The company the customer is in now. Without `joined` they were in it before and kept `role`. */
export interface Accepted {
  companyId: string;
  company: string;
  role: CompanyRole;
  joined: boolean;
}

/** `MAX_INVITED_EMAIL_BYTES` of `api/companies`. */
export const MAX_EMAIL_BYTES = 320;

function readInvitation(value: unknown): Invitation {
  const { id, name, email, role, order_limit: limit, invited_by: invitedBy, expires_at: expiresAt } = fields(value);
  if (typeof id !== 'string' || id === '' || typeof name !== 'string' || typeof email !== 'string' || typeof invitedBy !== 'string') throw malformed();
  return { id, name, email, role: readRole(role), limit: readLimit(limit), invitedBy, expiresAt: Date.parse(String(expiresAt)) };
}

const invitations = (companyId: string) => `/companies/${encodeURIComponent(companyId)}/invitations`;

/** Without `canInvite` this shop makes no invitations; those made before are still there. */
export function useInvitations(companyId: string, as: string) {
  const load = useCallback(async () => {
    const { items, can_invite: canInvite } = fields(await send('GET', invitations(companyId), undefined, as));
    if (!Array.isArray(items)) throw malformed();
    return { items: items.map(readInvitation), canInvite: canInvite === true };
  }, [companyId, as]);
  return useMemberRead(load);
}

/** An open invitation to the same address is replaced. `as` is the manager who invites. */
export const invite = (companyId: string, { limit, ...person }: Invited, as: string) => send('POST', invitations(companyId), { ...person, order_limit: limit }, as);

export const withdraw = (companyId: string, id: string, as: string) => send('DELETE', `${invitations(companyId)}/${encodeURIComponent(id)}`, undefined, as);

/** What an open invitation is for; the token opens it for anybody. It names nobody. */
export async function lookAt(token: string): Promise<Offer> {
  const { post } = await connect();
  const { company_name: company, role, expires_at: expiresAt } = fields(await post('/companies/invitations/look', { token }));
  if (typeof company !== 'string') throw malformed();
  return { company, role: readRole(role), expiresAt: Date.parse(String(expiresAt)) };
}

/** `as` accepts. It may be sent again after a lost answer: the same account then gets the same company. */
export async function accept(token: string, as: string): Promise<Accepted> {
  const { company_id: companyId, company_name: company, role, joined } = fields(await send('POST', '/companies/invitations/accept', { token }, as));
  if (typeof companyId !== 'string' || typeof company !== 'string') throw malformed();
  return { companyId, company, role: readRole(role), joined: joined === true };
}

/** The invitation lets nobody in any more. */
export const isOver = (reason: string) => refusalWord(reason) === 'no_invitation';

/** Refusals of the account that accepts; the invitation stays open. */
export type AcceptRefusal = 'notVerified' | 'otherEmail' | 'tooManyCompanies' | 'companyFull';
const ACCEPT: Record<string, AcceptRefusal> = { email_not_verified: 'notVerified', other_email_invited: 'otherEmail', too_many_companies: 'tooManyCompanies', company_full: 'companyFull' };
export const acceptRefusal = (reason: string): AcceptRefusal | undefined => ACCEPT[refusalWord(reason) ?? ''];

/** Refusals after which the same may be tried again later. */
export type InviteLater = 'full' | 'tooMany' | 'mailsSpent';
/** Refusals that say the page is out of date. */
export type InviteOutdated = 'noInvitation' | 'off' | 'notManager' | 'noCompany';

const LATER: Record<string, InviteLater> = { company_full: 'full', too_many_invitations: 'tooMany', invitation_mails_spent: 'mailsSpent' };
const OUTDATED: Record<string, InviteOutdated> = { no_invitation: 'noInvitation', invitations_off: 'off', not_a_manager: 'notManager' };

export const laterBy = (reason: string): InviteLater | undefined => LATER[refusalWord(reason) ?? ''];

export const inviteOutdatedBy = (status: number, reason: string): InviteOutdated | undefined => OUTDATED[refusalWord(reason) ?? ''] ?? (outdatedBy(status, reason) && 'noCompany');
