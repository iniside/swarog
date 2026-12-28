/** The way on for an order over the buyer's limit: it is sent to the managers in place of being ordered. */
import { useState } from 'react';
import { useNavigate } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { useText } from '../../i18n/core';
import { NoteField, noteFits, NotSent } from '../account/RequestParts';
import { approvalProblem, askApproval, requestPage, useSendKey } from '../approvals';
import type { ApprovalProblem, Contents } from '../approvals';
import { approvalText } from '../approvalText';
import { usePress } from '../usePress';

interface AskApprovalProps {
  companyId: string;
  userId: string;
  /** Absent while the cart needs no approval. The note and what the last press was told stay. */
  order?: Omit<Contents, 'note'>;
  /** `order` is as the shop counts it now. */
  ready: boolean;
  sending: () => void;
  /** Reads the cart and its price again. */
  again: () => void;
}

export function AskApproval({ companyId, userId, order, ready, sending, again }: AskApprovalProps) {
  const x = useText(approvalText);
  const navigate = useNavigate();
  const key = useSendKey();
  const { busy, press } = usePress();
  const [note, setNote] = useState('');
  const [problem, setProblem] = useState<{ why: ApprovalProblem }>();
  const send = () => {
    const contents = { ...order!, note };
    setProblem(undefined);
    sending();
    void press(
      () => askApproval(companyId, contents, key.of(contents), userId),
      ({ id }) => void navigate(requestPage(companyId, id), { state: { sent: true } }),
      (error) => {
        const why = approvalProblem(error);
        if (why === 'keyUsed') key.drop();
        setProblem({ why });
        if (why !== 'note' && why !== 'lost') again();
      },
    );
  };
  return (
    <>
      <NotSent problem={problem} />
      {order && (
        <section aria-label={x.ask} className="flex flex-col items-start gap-4 border-t border-line pt-4">
          <h2 className="type-title">{x.ask}</h2>
          <p className="max-w-prose">{x.askBody}</p>
          <ul className="flex max-w-prose list-disc flex-col gap-1 pl-5 type-small text-muted">
            {x.askPoints.map((point) => (
              <li key={point}>{point}</li>
            ))}
          </ul>
          <div className="w-full max-w-prose">
            <NoteField
              note={note}
              disabled={busy}
              refused={problem?.why === 'note'}
              onChange={(next) => {
                setNote(next);
                if (problem?.why === 'note') setProblem(undefined);
              }}
            />
          </div>
          <Button size="lg" loading={busy} disabled={!busy && !(ready && noteFits(note))} onClick={send}>
            {x.ask}
          </Button>
          <p role="status" className="type-small text-muted">
            {busy && x.sending}
          </p>
        </section>
      )}
    </>
  );
}
