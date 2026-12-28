/** What a request looks like wherever it is sent or shown. */
import { useEffect, useRef } from 'react';
import type { ReactNode } from 'react';
import { Link } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { Badge, Banner } from '@kovan/ds/components/Feedback';
import type { Tone } from '@kovan/ds/components/Feedback';
import { Textarea } from '@kovan/ds/components/Field';
import { OrderCard } from '@kovan/ds/components/Orders';
import { useI18n, useText } from '../../i18n/core';
import { MAX_NOTE_BYTES, requestPage, REQUESTS_PAGE } from '../approvals';
import type { Approval, ApprovalProblem, ApprovalState } from '../approvals';
import { approvalText } from '../approvalText';
import { companyText } from '../companyText';
import { ProductNames } from './OrderList';
import { tooLong } from './pagesText';

const TONES: Record<ApprovalState, Tone> = { waiting: 'info', changes_wanted: 'warning', approved: 'success', ordered: 'success', rejected: 'danger', withdrawn: 'neutral', expired: 'neutral' };

export function RequestState({ state }: { state: ApprovalState }) {
  const x = useText(approvalText);
  return <Badge tone={TONES[state]}>{x.states[state]}</Badge>;
}

/** A request in a list. `by` says who sent it. */
export function RequestRow({ request, companyId, by }: { request: Approval; companyId: string; by?: string }) {
  const x = useText(approvalText);
  const y = useText(companyText);
  const { moneyIn, date } = useI18n();
  const { id, state, revision, currency, createdAt, lines } = request;
  return (
    <OrderCard
      title={
        <Link to={requestPage(companyId, id)} className="focus-ring inline-flex min-h-11 items-center rounded-sm underline hover:text-accent">
          {x.one(createdAt === undefined ? id : date(createdAt))}
        </Link>
      }
      date={revision > 1 ? x.revision(revision) : ''}
      pills={<RequestState state={state} />}
      thumbnails={
        <div className="flex min-w-0 flex-col gap-1">
          <ProductNames lines={lines} />
          {by && <p className="break-words type-small">{by}</p>}
        </div>
      }
      total={[y.net(moneyIn(request.netTotal, currency)), y.gross(moneyIn(request.total, currency))].join(' · ')}
    />
  );
}

/** What is told after a press; each new `children` holder takes the focus. */
export function Told({ of, children }: { of: object | undefined; children: ReactNode }) {
  const told = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (of) told.current?.focus();
  }, [of]);
  return of ? (
    <div ref={told} tabIndex={-1} className="focus-ring rounded-skin">
      {children}
    </div>
  ) : null;
}

/** Why a sending came to nothing. A wrong note is told at its field. */
export function NotSent({ problem }: { problem?: { why: ApprovalProblem } }) {
  const x = useText(approvalText);
  return (
    <Told of={problem?.why === 'note' ? undefined : problem}>
      {problem && (
        <Banner
          tone="danger"
          title={problem.why === 'lost' ? x.unsure : x.notSent}
          action={
            ['full', 'keyUsed', 'lost'].includes(problem.why) && (
              <Link to={REQUESTS_PAGE} className={buttonClass({ variant: 'secondary', size: 'sm' })}>
                {x.toRequests}
              </Link>
            )
          }
        >
          {x.problems[problem.why]}
        </Banner>
      )}
    </Told>
  );
}

export const noteFits = (note: string) => !tooLong(note.trim(), MAX_NOTE_BYTES);

export function NoteField({ note, onChange, disabled, refused }: { note: string; onChange: (note: string) => void; disabled: boolean; refused: boolean }) {
  const x = useText(approvalText);
  return <Textarea label={x.note} hint={x.noteHint} value={note} disabled={disabled} error={!noteFits(note) ? x.noteTooLong : refused ? x.noteRefused : undefined} onChange={(event) => onChange(event.target.value)} />;
}
