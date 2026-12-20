import { Link, useParams } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { Article, DoDont, StepList } from '@kovan/ds/components/Business';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { Accordion, Breadcrumbs } from '@kovan/ds/components/Structure';
import { catalog } from '../../api/catalog';
import { content } from '../../api/content';
import type { Family } from '../../api/contract/catalog';
import type { CareGuideSummary, CareGuideView } from '../../api/contract/content';
import { ApiError } from '../../api/mock/control';
import { Illustration } from '@kovan/ds/components/Illustration';
import { cx } from '@kovan/ds/lib/cx';
import { StateView } from '../../app/StateView';
import { FamilyCard } from '../../features/FamilyCard';
import { useText, useT } from '../../i18n';
import { infoText } from '../../i18n/info';
import { useAsync } from '../../lib/useAsync';
import { useSettings } from '../../state/settings';

const crumbLink = 'focus-ring rounded-sm hover:text-text';

function GuideSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="flex flex-col gap-12">
      <div className="flex max-w-4xl flex-col gap-4">
        <Skeleton className="h-4 w-28" />
        <Skeleton className="h-16 w-full" />
        <Skeleton className="h-6 w-2/3" />
      </div>
      <div className="grid gap-12 lg:grid-cols-3">
        <div className="flex flex-col gap-6 lg:col-span-2">
          {Array.from({ length: 4 }, (_, i) => (
            <Skeleton key={i} className="h-20 w-full" />
          ))}
        </div>
        <Skeleton className="h-96 w-full" />
      </div>
    </div>
  );
}

function GuideNotFound() {
  const text = useText(infoText);
  const x = text.guide;
  return (
    <section className="flex flex-col items-center gap-6 rounded-skin border-skin border-dashed border-line p-12 text-center">
      <Illustration scene="no-results" className="w-40 md:w-48" />
      <h1 className="type-display-lg">{x.notFoundTitle}</h1>
      <p className="max-w-prose type-body-lg text-muted">{x.notFoundBody}</p>
      <div className="flex flex-wrap justify-center gap-3">
        <Link to="/care" className={buttonClass({ variant: 'primary', size: 'md' })}>
          {x.allGuides}
        </Link>
        <Link to="/contact" className={buttonClass({ variant: 'ghost', size: 'md' })}>
          {text.guides.askForge}
        </Link>
      </div>
    </section>
  );
}

function Neighbour({ guide, label, align }: { guide: CareGuideSummary; label: string; align: 'start' | 'end' }) {
  const { pick } = useT();
  return (
    <Link
      to={`/care/${guide.id}`}
      className={cx('focus-ring flex min-h-11 flex-1 flex-col gap-1 rounded-skin border-skin border-line bg-surface p-4 transition duration-base motion-heat hover:border-accent motion-reduce:transition-none', align === 'end' && 'sm:items-end sm:text-right')}
    >
      <span className="type-caption text-muted">{label}</span>
      <span className="type-title">{pick(guide.title)}</span>
    </Link>
  );
}

function Related({ families }: { families: Family[] }) {
  const x = useText(infoText).guide;
  const hood = useSettings((s) => s.hood);
  return (
    <section aria-labelledby="guide-related" className="flex flex-col gap-4">
      <h2 id="guide-related" className="type-heading">
        {x.relatedTitle}
      </h2>
      {families.length === 0 ? (
        <p className="text-muted">{x.relatedEmpty}</p>
      ) : (
        <HoodMarker on={hood} label="erp.stock">
          <ul className="grid gap-4 sm:grid-cols-2 lg:grid-cols-1">
            {families.map((family) => (
              <li key={family.id}>
                <FamilyCard family={family} layout="row" />
              </li>
            ))}
          </ul>
        </HoodMarker>
      )}
    </section>
  );
}

function GuideBody({ view, families }: { view: CareGuideView; families: Family[] }) {
  const x = useText(infoText).guide;
  const groups = useText(infoText).guides;
  const { t, pick } = useT();
  const { guide, previous, next } = view;
  const related = guide.related.map((id) => families.find((f) => f.id === id)).filter((f): f is Family => f !== undefined);
  const meta = (
    <span className="flex flex-wrap gap-x-4 gap-y-1">
      <span>{groups.minutes(guide.minutes)}</span>
      <span>
        {x.appliesTo}: {guide.applies_to.map((c) => groups.groups[c]).join(', ')}
      </span>
    </span>
  );
  return (
    <div className="flex flex-col gap-8">
      <Breadcrumbs
        label={t.nav.breadcrumbs}
        items={[
          { label: t.nav.home, node: <Link className={crumbLink} to="/">{t.nav.home}</Link> },
          { label: x.breadcrumb, node: <Link className={crumbLink} to="/care">{x.breadcrumb}</Link> },
          { label: pick(guide.title) },
        ]}
      />
      <Article eyebrow={x.eyebrow} title={pick(guide.title)} lead={pick(guide.lead)} meta={meta} aside={<Related families={related} />}>
        <section aria-labelledby="guide-steps" className="flex max-w-prose flex-col gap-6">
          <h2 id="guide-steps" className="type-heading">
            {x.stepsTitle}
          </h2>
          <div className="type-body-lg">
            <StepList steps={guide.steps.map((s) => ({ title: pick(s.title), body: pick(s.body) }))} />
          </div>
        </section>
        <section aria-labelledby="guide-habits" className="flex flex-col gap-6">
          <h2 id="guide-habits" className="type-heading">
            {x.doDontTitle}
          </h2>
          <DoDont doTitle={x.doTitle} dontTitle={x.dontTitle} dos={guide.dos.map(pick)} donts={guide.donts.map(pick)} />
        </section>
        {guide.faq.length > 0 ? (
          <section aria-labelledby="guide-faq" className="flex max-w-prose flex-col gap-6">
            <h2 id="guide-faq" className="type-heading">
              {x.faqTitle}
            </h2>
            <Accordion items={guide.faq.map((f) => ({ id: f.id, title: pick(f.question), content: <p className="text-muted">{pick(f.answer)}</p> }))} />
          </section>
        ) : null}
        <nav aria-label={x.allGuides} className="flex flex-col gap-4">
          <div className="flex flex-col gap-3 sm:flex-row">
            {previous ? <Neighbour guide={previous} label={x.previous} align="start" /> : null}
            {next ? <Neighbour guide={next} label={x.next} align="end" /> : null}
          </div>
          <Link to="/care" className="focus-ring min-h-11 self-start rounded-sm py-2 type-small font-semibold text-accent">
            {x.allGuides}
          </Link>
        </nav>
      </Article>
    </div>
  );
}

export function CareGuide() {
  const { id = '' } = useParams();
  const state = useAsync(() => Promise.all([content.guide(id), catalog.families()]), [id]);
  if (state.status === 'error' && state.error instanceof ApiError && state.error.kind === 'NotFound') return <GuideNotFound />;
  return (
    <StateView state={state} reload={state.reload} skeleton={<GuideSkeleton />}>
      {([view, families]) => <GuideBody view={view} families={families} />}
    </StateView>
  );
}
