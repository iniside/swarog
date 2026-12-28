/** A new version of a request: its own products with other quantities or fewer of them, at the prices of now. */
import { useEffect, useState } from 'react';
import type { RefObject } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Banner } from '@kovan/ds/components/Feedback';
import { Input } from '@kovan/ds/components/Field';
import { useI18n, useText } from '../../i18n/core';
import { approvalProblem, reviseApproval, useSendKey } from '../approvals';
import type { Approval, ApprovalProblem } from '../approvals';
import { approvalText } from '../approvalText';
import { MAX_QUANTITY } from '../cart';
import { COMPANY_OVER_LIMIT, problemOf, requoteForCompany } from '../companyPrices';
import type { CompanyProblem } from '../companyPrices';
import { Problem } from '../CompanyParts';
import { companyText } from '../companyText';
import { usePress } from '../usePress';
import { NoteField, noteFits, NotSent } from './RequestParts';
import { useAccount } from './session';

/** So a row of changes asks once. */
const QUOTE_DELAY_MS = 250;

const quantityOf = (typed: string) => {
  const n = /^\d{1,4}$/.test(typed.trim()) ? Number(typed) : 0;
  return n >= 1 && n <= MAX_QUANTITY ? n : undefined;
};

type Quote = Awaited<ReturnType<typeof requoteForCompany>>;

interface RequestEditorProps {
  companyId: string;
  request: Approval;
  onSent: (request: Approval) => void;
  /** The request does not stand as it was seen. */
  onChanged: () => void;
  onClose: () => void;
  /** Its heading, which takes the focus. */
  title: RefObject<HTMLHeadingElement | null>;
}

export function RequestEditor({ companyId, request, onSent, onChanged, onClose, title }: RequestEditorProps) {
  const x = useText(approvalText);
  const y = useText(companyText);
  const { moneyIn } = useI18n();
  const { userId } = useAccount();
  const key = useSendKey();
  const { busy, press } = usePress();
  const [rows, setRows] = useState(() => request.lines.map(({ productId, title, quantity }) => ({ productId, title, typed: String(quantity) })));
  const [note, setNote] = useState(request.note ?? '');
  const [problem, setProblem] = useState<{ why: ApprovalProblem }>();
  const [tick, setTick] = useState(0);
  const [answer, setAnswer] = useState<{ of: string; quote?: Quote; failed?: CompanyProblem }>();

  const method = request.delivery?.key;
  const lines = rows.flatMap(({ productId, typed }) => {
    const quantity = quantityOf(typed);
    return quantity === undefined ? [] : [{ product_id: productId, quantity }];
  });
  const whole = rows.length > 0 && lines.length === rows.length;
  const asked = whole ? JSON.stringify([lines, tick]) : '';
  useEffect(() => {
    if (asked === '') return;
    let live = true;
    const timer = setTimeout(() => {
      requoteForCompany(companyId, lines, method, userId).then(
        (quote) => live && setAnswer({ of: asked, quote }),
        (error) => live && setAnswer({ of: asked, failed: problemOf(error) }),
      );
    }, QUOTE_DELAY_MS);
    return () => {
      live = false;
      clearTimeout(timer);
    };
    // `lines` are in `asked`.
  }, [asked, companyId, method, userId]);

  const { quote, failed } = answer?.of === asked ? answer : {};
  const gone = quote?.kind === 'gone' ? quote.productIds : [];
  const { price, obstacle } = quote?.kind === 'price' ? quote : {};
  const sendable = price !== undefined && obstacle?.reason === COMPANY_OVER_LIMIT;
  const unknownVat = obstacle && !sendable ? rows.filter(({ productId }) => obstacle.productIds.includes(productId)).map(({ title }) => title) : [];

  const send = () => {
    const contents = { lines, method: method ?? null, note, total: price!.total };
    setProblem(undefined);
    void press(() => reviseApproval(companyId, request, contents, key.of(contents, request.revision), userId), onSent, (error) => {
      const why = approvalProblem(error);
      if (why === 'changed') {
        onChanged();
        return;
      }
      if (why === 'keyUsed') key.drop();
      setProblem({ why });
      if (why !== 'note' && why !== 'lost') setTick((n) => n + 1);
    });
  };
  return (
    <section aria-label={x.changeTitle} className="flex flex-col items-start gap-4 border-t border-line pt-4">
      <h2 ref={title} tabIndex={-1} className="focus-ring rounded-sm type-title">
        {x.changeTitle}
      </h2>
      <p className="max-w-prose text-muted">{x.changeBody}</p>
      <NotSent problem={problem} />
      <ul className="flex w-full flex-col gap-4">
        {rows.map(({ productId, title: name, typed }) => (
          <li key={productId} className="flex flex-wrap items-end justify-between gap-3">
            <span className="flex min-w-0 flex-col gap-1">
              <Input
                label={x.quantityOf(name)}
                inputMode="numeric"
                autoComplete="off"
                disabled={busy}
                value={typed}
                error={quantityOf(typed) === undefined ? x.quantityWrong(MAX_QUANTITY) : gone.includes(productId) ? x.gone : undefined}
                onChange={(event) => setRows((now) => now.map((row) => (row.productId === productId ? { ...row, typed: event.target.value } : row)))}
              />
            </span>
            <Button
              variant="ghost"
              size="sm"
              disabled={busy || rows.length === 1}
              aria-label={x.removeOf(name)}
              onClick={() => {
                setRows((now) => now.filter((row) => row.productId !== productId));
                // The button goes with its row.
                title.current?.focus();
              }}
            >
              {x.remove}
            </Button>
          </li>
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
      <div role="status" className="flex w-full flex-col gap-3">
        {whole && !quote && !failed && <p className="text-muted">{x.counting}</p>}
        {failed === 'unsupported' ? <Banner tone="warning" title={x.notCounted}>{x.problems.absent}</Banner> : failed && <Problem problem={failed} retry={() => setTick((n) => n + 1)} />}
        {price && (
          <dl className="flex flex-col gap-1 tabular-nums">
            {price.company?.net !== undefined && (
              <div className="flex justify-between gap-4">
                <dt className="text-muted">{x.nowNet}</dt>
                <dd className="font-semibold">{moneyIn(price.company.net, price.currency)}</dd>
              </div>
            )}
            <div className="flex justify-between gap-4">
              <dt className="text-muted">{x.nowGross}</dt>
              <dd>{moneyIn(price.total, price.currency)}</dd>
            </div>
          </dl>
        )}
        {price && !obstacle && (
          <Banner tone="info" title={x.withinLimit}>
            {x.withinLimitBody}
          </Banner>
        )}
        {obstacle && !sendable && (
          <Banner tone="warning" title={y.obstacle}>
            {unknownVat.length > 0 ? y.obstacleLines(unknownVat.join('; ')) : y.obstacleOther}
          </Banner>
        )}
      </div>
      <div className="flex flex-wrap gap-2">
        <Button loading={busy} disabled={!busy && !(sendable && noteFits(note))} onClick={send}>
          {x.sendAgain}
        </Button>
        <Button variant="ghost" disabled={busy} onClick={onClose}>
          {x.dropChanges}
        </Button>
      </div>
    </section>
  );
}
