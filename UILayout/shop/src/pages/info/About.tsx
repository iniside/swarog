import { Link } from 'react-router';
import { buttonClass } from '@kovan/ds/components/Button';
import { Article, Panel, PersonCard, ProseSection, StatGrid, StepList } from '@kovan/ds/components/Business';
import { Switch } from '@kovan/ds/components/Choice';
import { Badge, Skeleton } from '@kovan/ds/components/Feedback';
import { ImageSlot } from '@kovan/ds/components/Product';
import { content } from '../../api/content';
import type { AboutPage } from '../../api/contract/content';
import { StateView } from '../../app/StateView';
import { useText, useT } from '../../i18n';
import { infoText } from '../../i18n/info';
import { useAsync } from '../../lib/useAsync';
import { emit } from '../../state/hood';
import { useSettings } from '../../state/settings';

function AboutSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="flex flex-col gap-12">
      <div className="flex max-w-4xl flex-col gap-4">
        <Skeleton className="h-4 w-32" />
        <Skeleton className="h-16 w-full" />
        <Skeleton className="h-6 w-3/4" />
      </div>
      <div className="flex max-w-prose flex-col gap-3">
        {Array.from({ length: 4 }, (_, i) => (
          <Skeleton key={i} className="h-5 w-full" />
        ))}
      </div>
      <div className="grid gap-6 sm:grid-cols-2 lg:grid-cols-4">
        {Array.from({ length: 4 }, (_, i) => (
          <Skeleton key={i} className="aspect-square w-full" />
        ))}
      </div>
    </div>
  );
}

function PlatformPanel({ page }: { page: AboutPage }) {
  const x = useText(infoText).about;
  const { pick } = useT();
  const hood = useSettings((s) => s.hood);
  const set = useSettings((s) => s.set);
  const toggle = (on: boolean) => {
    set({ hood: on });
    if (on) {
      emit({
        name: 'shop.hood_enabled',
        plain: { en: 'The visitor opened the view under the hood', pl: 'Włączono widok pod maską' },
        source: 'shop',
        destination: 'shop',
        path: ['shop'],
        payload: { from: '/about' },
        proposed: false,
      });
    }
  };
  return (
    <section aria-labelledby="about-platform">
      <Panel tone="accent" action={<Badge tone="accent">{x.demoBadge}</Badge>}>
        <h2 id="about-platform" className="type-heading">
          {pick(page.platform.title)}
        </h2>
        <p className="max-w-prose type-body-lg">{pick(page.platform.body)}</p>
        <ul className="flex max-w-prose flex-col gap-3">
          {page.platform.points.map((point) => (
            <li key={point.en} className="flex gap-3">
              <span aria-hidden="true" className="mt-2 size-2 shrink-0 rounded-pill bg-accent" />
              <span>{pick(point)}</span>
            </li>
          ))}
        </ul>
        <div className="flex flex-col gap-3 border-t border-line pt-4">
          <p className="text-muted">{pick(page.platform.hoodHint)}</p>
          <Switch label={x.hoodSwitch} hint={x.hoodSwitchHint} checked={hood} onChange={(e) => toggle(e.currentTarget.checked)} />
          <p aria-live="polite" className="type-small text-success">
            {hood ? x.hoodOn : ''}
          </p>
        </div>
      </Panel>
    </section>
  );
}

function AboutBody({ page }: { page: AboutPage }) {
  const x = useText(infoText).about;
  const { pick } = useT();
  return (
    <Article eyebrow={pick(page.eyebrow)} title={pick(page.title)} lead={pick(page.lead)}>
      <div className="grid gap-12 lg:grid-cols-2">
        <ProseSection title={x.storyTitle}>
          {page.story.map((p) => (
            <p key={p.en}>{pick(p)}</p>
          ))}
        </ProseSection>
        <ProseSection title={pick(page.whySteelTitle)}>
          {page.whySteel.map((p) => (
            <p key={p.en}>{pick(p)}</p>
          ))}
        </ProseSection>
      </div>

      <section aria-labelledby="about-numbers" className="flex flex-col gap-6">
        <h2 id="about-numbers" className="type-heading">
          {x.numbersTitle}
        </h2>
        <StatGrid stats={page.stats.map((s) => ({ value: pick(s.value), label: pick(s.label) }))} />
      </section>

      <section aria-labelledby="about-process" className="flex flex-col gap-6">
        <div className="flex max-w-prose flex-col gap-2">
          <h2 id="about-process" className="type-heading">
            {x.processTitle}
          </h2>
          <p className="text-muted">{x.processLead}</p>
        </div>
        <StepList
          steps={page.process.map((s) => ({ title: pick(s.title), body: pick(s.body) }))}
          media={(i) => {
            const step = page.process[i]!;
            return <ImageSlot shape={step.shape} ratio="portrait" lit={i === 0} alt={pick(step.caption)} caption={pick(step.caption)} />;
          }}
        />
      </section>

      <section aria-labelledby="about-people" className="flex flex-col gap-6">
        <h2 id="about-people" className="type-heading">
          {x.peopleTitle}
        </h2>
        <ul className="grid gap-4 sm:grid-cols-2 lg:grid-cols-4">
          {page.people.map((person) => (
            <li key={person.name}>
              <PersonCard name={person.name} role={pick(person.role)} bio={pick(person.bio)} />
            </li>
          ))}
        </ul>
      </section>

      <PlatformPanel page={page} />

      <nav aria-labelledby="about-next" className="flex flex-col gap-4">
        <h2 id="about-next" className="type-heading">
          {x.nextTitle}
        </h2>
        <div className="flex flex-wrap gap-3">
          <Link to="/products" className={buttonClass({ variant: 'primary', size: 'lg' })}>
            {x.toProducts}
          </Link>
          <Link to="/care" className={buttonClass({ variant: 'secondary', size: 'lg' })}>
            {x.toCare}
          </Link>
          <Link to="/contact" className={buttonClass({ variant: 'ghost', size: 'lg' })}>
            {x.toContact}
          </Link>
        </div>
      </nav>
    </Article>
  );
}

export function About() {
  const state = useAsync(() => content.about(), []);
  return (
    <StateView state={state} reload={state.reload} skeleton={<AboutSkeleton />}>
      {(page) => <AboutBody page={page} />}
    </StateView>
  );
}
