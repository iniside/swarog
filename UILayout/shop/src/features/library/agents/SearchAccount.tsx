import { useState } from 'react';
import { RetrievalTrace, ScoreBar, PassageRow, ReasonCard, markTerms } from '@kovan/ds/components/AgentSearch';
import { BudgetMeter, LimitField, SecretField, ApprovalCard, ActivityRow } from '@kovan/ds/components/AgentAccount';
import { SourceCitation } from '@kovan/ds/components/Platform';
import { ImageSlot, Price, StockIndicator } from '@kovan/ds/components/Product';
import { StatusPill } from '@kovan/ds/components/Feedback';
import { Button } from '@kovan/ds/components/Button';
import { useT, useText } from '../../../i18n';
import { LibSection, Specimen, StateRow } from '../kit';
import { agentsText } from '../text/agents';

const noop = () => undefined;
const SHAPES = ['knife', 'pan', 'knife'] as const;

export function SearchSection() {
  const x = useText(agentsText);
  const s = x.search;
  const { money } = useT();
  return (
    <LibSection id="agent-search" title={s.title} lead={s.lead}>
      <Specimen name="RetrievalTrace" proposed>
        <StateRow label={s.traceStates.full} stack>
          <RetrievalTrace title={s.traceTitle} lead={s.traceLead} steps={s.steps} />
        </StateRow>
        <StateRow label={s.traceStates.short} stack>
          <RetrievalTrace title={s.traceTitle} steps={s.steps.slice(0, 2)} />
        </StateRow>
      </Specimen>
      <Specimen name="ScoreBar" proposed>
        <StateRow label={s.scoreStates.normal} stack>
          <ScoreBar label={s.scoreLabels.use} value={0.74} />
        </StateRow>
        <StateRow label={s.scoreStates.strong} stack>
          <ScoreBar label={s.scoreLabels.budget} value={0.96} strong />
        </StateRow>
        <StateRow label={s.scoreStates.custom} stack>
          <ScoreBar label={s.scoreLabels.gift} value={4} max={5} display="4 / 5" />
        </StateRow>
      </Specimen>
      <Specimen name="PassageRow · markTerms" proposed note={s.markLabel}>
        <StateRow label={s.passageKindReview} stack>
          <PassageRow kind={s.passageKindReview} product={s.results[0]?.title ?? ''} text={s.passageReview} terms={s.passageTerms} score={0.91} scoreLabel={x.common.relevance} />
        </StateRow>
        <StateRow label={s.passageKindSpec} stack>
          <PassageRow kind={s.passageKindSpec} product={s.results[0]?.title ?? ''} text={s.passageSpec} terms={s.passageTerms} score={0.84} scoreLabel={x.common.relevance} />
        </StateRow>
        <StateRow label="markTerms()" stack>
          <p className="type-body">{markTerms(s.passageReview, s.passageTerms)}</p>
        </StateRow>
      </Specimen>
      <Specimen name="ReasonCard" proposed note={`“${s.query}”`} className="lg:grid-cols-3">
        {s.results.map((r, i) => (
          <ReasonCard
            key={r.title}
            rank={i + 1}
            rankLabel={s.rank(i + 1)}
            media={<ImageSlot shape={SHAPES[i] ?? 'knife'} alt={r.title} lit={i === 0} />}
            title={r.title}
            price={<Price amount={money(r.price)} />}
            stock={<StockIndicator tone={r.tone} label={r.stock} detail={i === 1 ? s.giftWrap : undefined} />}
            reasonLabel={s.reasonLabel}
            reason={r.reason}
            sources={i === 0 ? <SourceCitation source={s.passageKindReview} passage={s.passageReview} score={0.91} scoreLabel={x.common.relevance} /> : <span className="type-caption text-muted">{s.sourcesFrom(i + 2)}</span>}
            actions={
              <Button size="sm" variant={i === 0 ? 'primary' : 'secondary'} onClick={noop}>
                {x.common.addToCart}
              </Button>
            }
          />
        ))}
      </Specimen>
    </LibSection>
  );
}

function Budget({ spent }: { spent: number }) {
  const a = useText(agentsText).account;
  const { money } = useT();
  return <BudgetMeter label={a.budgetLabel} spent={spent} budget={1500_00} spentText={money(spent)} budgetText={money(1500_00)} status={a.budgetStatus} />;
}

export function AccountSection() {
  const x = useText(agentsText);
  const a = x.account;
  const { money } = useT();
  const [limit, setLimit] = useState(400);
  const [masked, setMasked] = useState(true);
  const [copyState, setCopyState] = useState<'idle' | 'copied' | 'failed'>('idle');
  const [decided, setDecided] = useState(false);
  const approval = (isDecided: boolean, interactive: boolean) => (
    <ApprovalCard
      title={a.approvalTitle}
      meta={a.approvalMeta}
      status={isDecided ? <StatusPill tone="success" label={a.approvedStatus} /> : <StatusPill tone="warning" label={a.waiting} live />}
      why={a.approvalWhy}
      whyLabel={a.whyLabel}
      lines={
        <p className="flex justify-between gap-4 type-small">
          <span>{a.approvalLine}</span>
          <span className="tabular-nums">{money(59_00)}</span>
        </p>
      }
      totalLabel={a.totalLabel}
      total={money(59_00)}
      decided={isDecided}
      actions={
        isDecided ? undefined : (
          <>
            <Button size="sm" onClick={interactive ? () => setDecided(true) : noop}>
              {a.approve}
            </Button>
            <Button variant="ghost" size="sm" onClick={noop}>
              {a.decline}
            </Button>
          </>
        )
      }
    />
  );
  return (
    <LibSection id="agent-account" title={a.title} lead={a.lead}>
      <Specimen name="BudgetMeter" proposed note={a.budgetNote}>
        <StateRow label={a.budgetStates.normal} stack>
          <Budget spent={420_00} />
        </StateRow>
        <StateRow label={a.budgetStates.near} stack>
          <Budget spent={1310_00} />
        </StateRow>
        <StateRow label={a.budgetStates.over} stack>
          <Budget spent={1500_00} />
        </StateRow>
      </Specimen>
      <Specimen name="LimitField" proposed>
        <StateRow label={a.limitStates.normal} stack>
          <LimitField label={a.limitLabel} hint={a.limitHint} value={limit} min={50} max={1500} step={50} unit={a.limitUnit} onChange={setLimit} />
        </StateRow>
        <StateRow label={a.limitStates.error} stack>
          <LimitField label={a.limitLabel} value={1800} min={50} max={2000} step={50} unit={a.limitUnit} error={a.limitError} onChange={noop} />
        </StateRow>
        <StateRow label={a.limitStates.disabled} stack>
          <LimitField label={a.limitLabel} value={400} min={50} max={1500} unit={a.limitUnit} disabled onChange={noop} />
        </StateRow>
      </Specimen>
      <Specimen name="SecretField" proposed>
        <StateRow label={a.secretStates.masked} stack>
          <SecretField label={a.secretLabel} value="kvn_agent_7Q2mX9pLr4tW8sZ1" masked copyLabel={a.copy} copiedLabel={a.copied} failedLabel={a.copyFailed} />
        </StateRow>
        <StateRow label={a.secretStates.revealed} stack>
          <SecretField
            label={a.secretLabel}
            value="kvn_agent_7Q2mX9pLr4tW8sZ1"
            masked={masked}
            copyLabel={a.copy}
            copyState={copyState}
            copiedLabel={a.copied}
            failedLabel={a.copyFailed}
            onCopy={() => {
              setCopyState('copied');
              setMasked(true);
            }}
            note={a.secretNote}
          />
          {masked ? (
            <Button
              variant="secondary"
              size="sm"
              onClick={() => {
                setMasked(false);
                setCopyState('idle');
              }}
            >
              {a.secretStates.revealed}
            </Button>
          ) : null}
        </StateRow>
        <StateRow label={a.secretStates.failed} stack>
          <SecretField label={a.secretLabel} value="kvn_agent_7Q2mX9pLr4tW8sZ1" masked={false} copyLabel={a.copy} copyState="failed" copiedLabel={a.copied} failedLabel={a.copyFailed} onCopy={noop} />
        </StateRow>
      </Specimen>
      <Specimen name="ApprovalCard" proposed>
        <StateRow label={a.approvalStates.pending} stack>
          {approval(decided, true)}
        </StateRow>
        <StateRow label={a.approvalStates.decided} stack>
          {approval(true, false)}
        </StateRow>
      </Specimen>
      <Specimen name="ActivityRow" proposed>
        <StateRow label={a.activityStates.kinds} stack>
          <ul className="grid">
            {a.activity.map((row, i) => (
              <ActivityRow key={row.title} icon={row.icon} tone={row.tone} title={row.title} time={a.activityTimes[i] ?? ''} meta={row.meta || undefined} />
            ))}
          </ul>
        </StateRow>
        <StateRow label={a.activityStates.withDetail} stack>
          <ul className="grid">
            <ActivityRow icon="sparkles" tone="accent" title={a.activity[0]?.title ?? ''} time="14:20" meta={a.activity[0]?.meta}>
              <p className="type-small text-muted">{a.activityDetail}</p>
            </ActivityRow>
          </ul>
        </StateRow>
      </Specimen>
    </LibSection>
  );
}
