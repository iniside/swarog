import { Link } from 'react-router';
import { DoDont, Highlight, PersonCard, ProseSection, StatGrid, StepList, SystemStatusRow } from '@kovan/ds/components/Business';
import { buttonClass } from '@kovan/ds/components/Button';
import { ImageSlot } from '@kovan/ds/components/Product';
import { useText } from '../../../i18n';
import { Specimen, StateRow } from '../kit';
import { flowText } from '../text/flow';

export function ContentSpecimens() {
  const t = useText(flowText).business.content;
  return (
    <>
      <Specimen name="Article" note={t.articleNote}>
        <div className="flex flex-wrap gap-3">
          <Link to="/about" className={buttonClass({ variant: 'secondary', size: 'md' })}>{t.about}</Link>
          <Link to="/care" className={buttonClass({ variant: 'secondary', size: 'md' })}>{t.care}</Link>
        </div>
      </Specimen>
      <Specimen name="ProseSection">
        <ProseSection title={t.proseTitle}>
          {t.prose.map((line) => <p key={line}>{line}</p>)}
        </ProseSection>
      </Specimen>
      <Specimen name="StepList">
        <StepList steps={t.steps} media={(index) => <ImageSlot shape="pan" ratio="wide" alt={t.stepAlt(index + 1)} />} />
      </Specimen>
      <Specimen name="DoDont">
        <DoDont doTitle={t.doTitle} dontTitle={t.dontTitle} dos={t.dos} donts={t.donts} />
      </Specimen>
      <Specimen name="StatGrid">
        <StatGrid stats={t.stats} />
      </Specimen>
      <Specimen name="PersonCard">
        <div className="max-w-sm">
          <PersonCard name={t.person.name} role={t.person.role} bio={t.person.bio} />
        </div>
      </Specimen>
      <Specimen name="Highlight">
        <StateRow label={t.highlightLabel(t.highlightQuery)}>
          <p className="type-body text-text">
            <Highlight text={t.highlightText} query={t.highlightQuery} />
          </p>
        </StateRow>
      </Specimen>
      <Specimen name="SystemStatusRow">
        <div className="grid gap-2">
          {t.systems.map((s) => <SystemStatusRow key={s.name} name={s.name} role={s.role} state={s.state} tone={s.tone} />)}
        </div>
      </Specimen>
    </>
  );
}
