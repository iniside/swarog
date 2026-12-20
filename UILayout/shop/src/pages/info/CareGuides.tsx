import { Link } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { ImageSlot } from '@kovan/ds/components/Product';
import type { CategoryId } from '../../api/contract/catalog';
import { content } from '../../api/content';
import type { CareGuideSummary } from '../../api/contract/content';
import { Empty, StateView } from '../../app/StateView';
import { useText, useT } from '../../i18n';
import { infoText } from '../../i18n/info';
import { useAsync } from '../../lib/useAsync';

const order: CategoryId[] = ['knives', 'pans', 'fire', 'home'];

export function GuideCard({ guide, headingLevel = 3 }: { guide: CareGuideSummary; headingLevel?: 2 | 3 }) {
  const x = useText(infoText).guides;
  const { pick } = useT();
  const Heading = headingLevel === 2 ? 'h2' : 'h3';
  return (
    <Link
      to={`/care/${guide.id}`}
      className="focus-ring group flex h-full flex-col gap-4 rounded-skin border-skin border-line bg-surface p-4 transition duration-base motion-heat hover:border-accent hover:shadow-2 motion-reduce:transition-none"
    >
      <ImageSlot shape={guide.shape} ratio="wide" alt="" />
      <div className="flex flex-1 flex-col gap-2">
        <span className="type-mono text-muted">{x.minutes(guide.minutes)}</span>
        <Heading className="type-title group-hover:text-accent">{pick(guide.title)}</Heading>
        <p className="type-small text-muted">{pick(guide.lead)}</p>
      </div>
      <span className="type-small font-semibold text-accent">{x.read}</span>
    </Link>
  );
}

function GuidesSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="flex flex-col gap-10">
      {Array.from({ length: 2 }, (_, g) => (
        <div key={g} className="flex flex-col gap-4">
          <Skeleton className="h-8 w-48" />
          <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
            {Array.from({ length: 3 }, (_, i) => (
              <div key={i} className="flex flex-col gap-3 rounded-skin border-skin border-line p-4">
                <Skeleton className="aspect-video w-full" />
                <Skeleton className="h-4 w-24" />
                <Skeleton className="h-6 w-3/4" />
                <Skeleton className="h-4 w-full" />
              </div>
            ))}
          </div>
        </div>
      ))}
    </div>
  );
}

function GuideGroups({ guides }: { guides: CareGuideSummary[] }) {
  const x = useText(infoText).guides;
  const groups = order.map((id) => ({ id, items: guides.filter((g) => g.applies_to.includes(id)) })).filter((g) => g.items.length > 0);
  return (
    <div className="flex flex-col gap-12">
      {groups.map((group) => (
        <section key={group.id} aria-labelledby={`care-${group.id}`} className="flex flex-col gap-4">
          <h2 id={`care-${group.id}`} className="type-heading">
            {x.groups[group.id]}
          </h2>
          <ul className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3">
            {group.items.map((guide) => (
              <li key={guide.id}>
                <GuideCard guide={guide} />
              </li>
            ))}
          </ul>
        </section>
      ))}
    </div>
  );
}

export function CareGuides() {
  const x = useText(infoText).guides;
  const state = useAsync(() => content.guides(), []);
  return (
    <div className="flex flex-col gap-10">
      <header className="flex max-w-3xl flex-col gap-3">
        <span className="type-mono text-accent">{x.eyebrow}</span>
        <h1 className="type-display-xl">{x.title}</h1>
        <p className="type-body-lg text-muted">{x.lead}</p>
      </header>
      <StateView state={state} reload={state.reload} skeleton={<GuidesSkeleton />}>
        {(guides) =>
          guides.length === 0 ? (
            <Empty
              illustration="no-results"
              title={x.emptyTitle}
              body={x.emptyBody}
              action={
                <Link to="/contact" className={buttonClass({ variant: 'primary', size: 'md' })}>
                  {x.askForge}
                </Link>
              }
            />
          ) : (
            <GuideGroups guides={guides} />
          )
        }
      </StateView>
    </div>
  );
}
