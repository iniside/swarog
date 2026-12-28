/** Asks a manager once more before a decision, which nobody can undo. */
import { useEffect, useState } from 'react';
import { Textarea } from '@kovan/ds/components/Field';
import { useI18n, useText } from '../../i18n/core';
import type { Approval } from '../approvals';
import { decide, decisionProblem } from '../decisions';
import type { DecisionProblem, Verdict } from '../decisions';
import { decisionText } from '../decisionText';
import { useSaveForm } from './Form';
import { FormDialog } from './FormDialog';
import { noteFits } from './RequestParts';
import { useAccount } from './session';

const COMMENT = 'decision-comment';

interface DecisionDialogProps {
  companyId: string;
  /** As the manager saw it before the question. */
  request: Approval;
  /** The page has read that it does not stand so any more. */
  outdated: boolean;
  verdict: Verdict;
  /** The comment to start from. */
  draft: string;
  onDone: (request: Approval) => void;
  readAgain: () => Promise<void>;
  /** The request does not wait as it was seen, so nothing more is sent. */
  onMoved: (comment: string) => void;
  /** `refused`: the shop took no decision before, or nobody knows, so the page may be out of date. */
  onClose: (refused: boolean) => void;
}

export function DecisionDialog({ companyId, request, outdated, verdict, draft, onDone, readAgain, onMoved, onClose }: DecisionDialogProps) {
  const x = useText(decisionText);
  const { moneyIn } = useI18n();
  const { userId } = useAccount();
  const [comment, setComment] = useState(draft);
  const [why, setWhy] = useState<DecisionProblem>();
  const [moving, setMoving] = useState(false);
  const needed = verdict !== 'approved';
  const wrong = () => (!noteFits(comment) ? x.commentTooLong : needed && comment.trim() === '' ? x.commentMissing : undefined);
  const form = useSaveForm({
    check: () => ({ [COMMENT]: wrong() }),
    save: async () => {
      try {
        onDone(await decide(companyId, request, verdict, comment, userId));
      } catch (error) {
        const found = decisionProblem(error);
        setWhy(found);
        if (found === 'changed') {
          setMoving(true);
          void readAgain().then(() => onMoved(comment));
        }
        throw error;
      }
    },
    saved: () => undefined,
    refused: (_status, reason) => (/^comment\b/.test(reason) ? { [COMMENT]: x.commentRefused } : undefined),
  });
  // An answer still on its way tells more than the read.
  const over = outdated && !form.busy && !moving;
  useEffect(() => {
    if (over) onMoved(comment);
    // Once, with the comment of that moment.
  }, [over]);
  const told = why !== undefined && why !== 'comment' && !moving && !form.busy;
  return (
    <FormDialog
      id="decide-request"
      title={x.titles[verdict]}
      submit={{ approved: x.approve, changes_wanted: x.change, rejected: x.reject }[verdict]}
      danger={verdict === 'rejected'}
      form={form}
      busy={form.busy || moving}
      problem={told ? { title: why === 'lost' ? x.unsure : x.notDecided, body: x.problems[why] } : undefined}
      onClose={() => onClose(why !== undefined && why !== 'comment')}
    >
      <p>{x.effects[verdict](moneyIn(request.total, request.currency))}</p>
      <p className="font-semibold">{x.final}</p>
      <Textarea
        id={COMMENT}
        label={x.comment}
        hint={needed ? x.commentHint : `${x.commentOptional} ${x.commentHint}`}
        value={comment}
        // A complaint goes as soon as the comment is right.
        error={!noteFits(comment) ? x.commentTooLong : why === 'comment' ? x.commentRefused : form.errors[COMMENT] && wrong()}
        onChange={(event) => {
          setComment(event.target.value);
          if (why === 'comment') setWhy(undefined);
        }}
      />
    </FormDialog>
  );
}
