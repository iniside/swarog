import { Link } from 'react-router';
import { DropBanner, Hero, MakingStrip, ProofTicker, SectionHead } from '@kovan/ds/components/Browse';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Countdown, Skeleton, StatusPill } from '@kovan/ds/components/Feedback';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { ImageSlot } from '@kovan/ds/components/Product';
import { browse } from '../api/browse';
import { catalog, findVariantSync } from '../api/catalog';
import type { Drop, SocialProof } from '../api/contract/browse';
import type { Category, Family } from '../api/contract/catalog';
import { GridSkeleton, StateView } from '../app/StateView';
import { FamilyCard } from '../features/FamilyCard';
import { useT, useText } from '../i18n';
import { browseText } from '../i18n/browse';
import { useAsync } from '../lib/useAsync';
import { useCart } from '../state/cart';
import { clock } from '../state/clock';
import { emit } from '../state/hood';
import { useLists } from '../state/lists';
import { useSettings } from '../state/settings';

interface HomeData {
  categories: Category[];
  families: Family[];
  drop: Drop;
  proof: SocialProof;
}

const grid = 'grid grid-cols-2 gap-4 lg:grid-cols-4';

export function Home() {
  const { t } = useT();
  const text = useText(browseText);
  const state = useAsync<HomeData>(
    () => Promise.all([catalog.categories(), catalog.families(), browse.drop(), browse.proof()]).then(([categories, families, drop, proof]) => ({ categories, families, drop, proof })),
    [],
  );
  return (
    <div className="flex flex-col gap-16 md:gap-24">
      <Hero
        eyebrow={t.home.eyebrow}
        title={t.home.title}
        lead={t.home.lead}
        footnote={text.home.heroNote}
        media={<ImageSlot shape="knife" ratio="wide" alt={text.home.heroAlt} lit />}
        actions={
          <>
            <Link to="/products" className={buttonClass({ variant: 'primary', size: 'lg' })}>
              {t.home.shop}
            </Link>
            <Link to="/about" className={buttonClass({ variant: 'secondary', size: 'lg' })}>
              {t.home.story}
            </Link>
          </>
        }
      />
      <StateView state={state} reload={state.reload} skeleton={<HomeSkeleton />}>
        {(data) => (
          <>
            <Categories categories={data.categories} families={data.families} />
            <DropSection drop={data.drop} family={data.families.find((f) => f.id === data.drop.family_id)} reload={state.reload} />
            <PersonalRows />
            <RecentRow families={data.families} />
            <Proof proof={data.proof} families={data.families} />
          </>
        )}
      </StateView>
      <Making />
    </div>
  );
}

function HomeSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="flex flex-col gap-16 md:gap-24">
      <div className="flex flex-col gap-6">
        <Skeleton className="h-10 w-64" />
        <div className={grid}>
          {Array.from({ length: 4 }, (_, i) => (
            <div key={i} className="flex flex-col gap-3 rounded-skin border-skin border-line p-3">
              <Skeleton className="aspect-square w-full" />
              <Skeleton className="h-6 w-2/3" />
              <Skeleton className="h-4 w-1/2" />
            </div>
          ))}
        </div>
      </div>
      <div className="grid gap-6 rounded-skin border-skin border-line p-4 md:p-8 lg:grid-cols-2">
        <Skeleton className="aspect-video w-full" />
        <div className="flex flex-col justify-center gap-4">
          <Skeleton className="h-4 w-32" />
          <Skeleton className="h-12 w-3/4" />
          <Skeleton className="h-16 w-full" />
          <Skeleton className="h-3 w-full" />
          <Skeleton className="h-12 w-48" />
        </div>
      </div>
      <div className="flex flex-col gap-6">
        <Skeleton className="h-10 w-72" />
        <GridSkeleton count={4} />
      </div>
    </div>
  );
}

function Categories({ categories, families }: { categories: Category[]; families: Family[] }) {
  const { t, pick } = useT();
  const text = useText(browseText);
  return (
    <section aria-labelledby="home-categories" className="flex flex-col gap-6">
      <SectionHead id="home-categories" title={t.home.categories} />
      <ul className={grid}>
        {categories.map((c) => (
          <li key={c.id}>
            <Link to={`/products?category=${c.id}`} className="focus-ring group flex h-full flex-col gap-3 rounded-skin border-skin border-line bg-surface p-3 transition motion-strike hover:border-accent hover:shadow-2">
              <ImageSlot shape={c.shape} alt="" />
              <span className="type-title">{pick(c.name)}</span>
              <span className="type-small text-muted">{pick(c.blurb)}</span>
              <span className="mt-auto type-caption text-accent">{text.home.categoryCount(families.filter((f) => f.category === c.id).length)}</span>
            </Link>
          </li>
        ))}
      </ul>
    </section>
  );
}

function DropSection({ drop, family, reload }: { drop: Drop; family?: Family; reload: () => void }) {
  const { pick } = useT();
  const text = useText(browseText);
  const hood = useSettings((s) => s.hood);
  const waiting = useLists((s) => s.waitlist.includes(drop.family_id));
  const toggleWaitlist = useLists((s) => s.toggleWaitlist);
  const canWait = drop.status === 'sold_out' || drop.status === 'upcoming';
  const title = pick(drop.title);
  const status =
    drop.status === 'open' ? (
      <>
        <StatusPill tone="success" label={text.home.open} live />
        <span className="type-small text-muted">{text.home.closesIn}</span>
        <Countdown endsAt={drop.closes_at} now={clock.now} label={text.home.closesIn} expiredLabel={text.home.over} onExpire={reload} className="type-heading" />
      </>
    ) : drop.status === 'upcoming' ? (
      <>
        <StatusPill tone="info" label={text.home.upcoming} />
        <span className="type-small text-muted">{text.home.opensIn}</span>
        <Countdown endsAt={drop.opens_at} now={clock.now} label={text.home.opensIn} expiredLabel={text.home.open} onExpire={reload} className="type-heading" />
      </>
    ) : drop.status === 'sold_out' ? (
      <StatusPill tone="warning" label={text.home.soldOut} />
    ) : (
      <StatusPill tone="neutral" label={text.home.closed} />
    );
  const onWait = () => {
    if (!waiting) {
      emit({
        name: 'drop.waitlist_joined',
        plain: { en: 'The shop put the visitor on the waitlist for the next batch', pl: 'Sklep zapisał odwiedzającego na listę oczekujących na następną partię' },
        source: 'shop',
        destination: 'swarog',
        path: ['shop', 'swarog'],
        payload: { drop_id: drop.id, family_id: drop.family_id, status: drop.status },
        proposed: true,
      });
    }
    toggleWaitlist(drop.family_id);
  };
  return (
    <HoodMarker on={hood} label="erp.stock">
      <DropBanner
        eyebrow={text.home.dropEyebrow}
        title={title}
        lead={pick(drop.lead)}
        shape={family?.shape ?? 'axe'}
        alt={family ? pick(family.name) : title}
        status={status}
        left={drop.left}
        batch={drop.batch}
        leftLabel={drop.left === 0 ? text.home.allGone(drop.batch) : text.home.left(drop.left, drop.batch)}
        meterLabel={text.home.meter}
        dimmed={drop.status === 'sold_out' || drop.status === 'closed'}
        actions={
          <>
            <Link to={`/product/${drop.family_id}`} className={buttonClass({ variant: canWait ? 'secondary' : 'primary', size: 'lg' })}>
              {text.home.view}
            </Link>
            {canWait ? (
              <Button variant={waiting ? 'secondary' : 'primary'} size="lg" aria-pressed={waiting} onClick={onWait}>
                {waiting ? text.home.waitLeave : text.home.waitJoin}
              </Button>
            ) : null}
          </>
        }
        note={
          canWait ? (
            <p aria-live="polite">
              {waiting ? text.home.waitOn : text.home.waitPitch} {drop.status === 'sold_out' ? pick(drop.next_batch) : null}
            </p>
          ) : null
        }
      />
    </HoodMarker>
  );
}

function PersonalRows() {
  const { pick } = useT();
  const text = useText(browseText);
  const recent = useLists((s) => s.recent);
  const items = useCart((s) => s.items);
  const cartFamilies = [...new Set(items.map((i) => findVariantSync(i.product_id)?.family.id).filter((id): id is string => Boolean(id)))];
  const recentKey = recent.join(',');
  const cartKey = cartFamilies.join(',');
  const state = useAsync(() => browse.rows({ recent: recentKey ? recentKey.split(',') : [], cart_family_ids: cartKey ? cartKey.split(',') : [] }), [recentKey, cartKey]);
  return (
    <StateView
      state={state}
      reload={state.reload}
      skeleton={
        <div className="flex flex-col gap-6">
          <Skeleton className="h-10 w-72" />
          <GridSkeleton count={4} />
        </div>
      }
    >
      {(rows) => (
        <div className="flex flex-col gap-16">
          {rows.map((row) => (
            <section key={row.id} aria-labelledby={`home-row-${row.id}`} className="flex flex-col gap-6">
              <SectionHead id={`home-row-${row.id}`} title={text.home.rowsTitle} reason={pick(row.reason)} />
              <div className={grid}>
                {row.families.slice(0, 4).map((f) => (
                  <FamilyCard key={f.id} family={f} quick />
                ))}
              </div>
            </section>
          ))}
        </div>
      )}
    </StateView>
  );
}

function RecentRow({ families }: { families: Family[] }) {
  const text = useText(browseText);
  const recent = useLists((s) => s.recent);
  const seen = recent.map((id) => families.find((f) => f.id === id)).filter((f): f is Family => Boolean(f)).slice(0, 4);
  if (seen.length === 0) return null;
  return (
    <section aria-labelledby="home-recent" className="flex flex-col gap-6">
      <SectionHead id="home-recent" title={text.home.recentTitle} reason={text.home.recentReason} />
      <div className={grid}>
        {seen.map((f) => (
          <FamilyCard key={f.id} family={f} quick />
        ))}
      </div>
    </section>
  );
}

function Proof({ proof, families }: { proof: SocialProof; families: Family[] }) {
  const { pick, lang } = useT();
  const text = useText(browseText);
  const [open, close] = lang === 'pl' ? ['„', '”'] : ['“', '”'];
  const name = (id: string) => {
    const family = families.find((f) => f.id === id);
    return family ? pick(family.name) : '';
  };
  const items = [
    text.home.forged(proof.forged_this_month),
    ...proof.purchases.map((p) => text.home.bought(p.name, pick(p.from), p.female, name(p.family_id), text.home.ago(p.minutes_ago))),
    ...proof.quotes.map((q) => `${open}${pick(q.text)}${close} — ${q.author}, ${q.city}`),
  ];
  return (
    <section aria-labelledby="home-proof" className="flex flex-col gap-6">
      <SectionHead id="home-proof" title={text.home.proofTitle} />
      {proof.purchases.length === 0 && proof.quotes.length === 0 ? <p className="type-small text-muted">{text.home.proofError}</p> : null}
      <ProofTicker items={items} label={text.home.ticker} pauseLabel={text.home.pause} playLabel={text.home.play} />
      {proof.quotes.length > 0 ? (
        <ul className="grid gap-4 md:grid-cols-3">
          {proof.quotes.slice(0, 3).map((q) => (
            <li key={q.id}>
              <figure className="flex h-full flex-col gap-3 rounded-skin border-skin border-line bg-surface p-5">
                <blockquote className="type-body-lg">{pick(q.text)}</blockquote>
                <figcaption className="mt-auto type-small text-muted">
                  {q.author}, {q.city} · <Link to={`/product/${q.family_id}`} className="focus-ring rounded-sm text-text underline-offset-4 hover:underline">{name(q.family_id)}</Link>
                </figcaption>
              </figure>
            </li>
          ))}
        </ul>
      ) : null}
    </section>
  );
}

function Making() {
  const text = useText(browseText);
  const link = 'focus-ring inline-flex min-h-11 w-fit items-center rounded-sm type-small font-semibold text-accent underline-offset-4 hover:underline';
  const steps = text.home.making.map((step, index) => ({
    ...step,
    link:
      index === 0 ? (
        <Link to="/about" className={link}>
          {text.home.makingAbout}
        </Link>
      ) : index === text.home.making.length - 1 ? (
        <Link to="/care" className={link}>
          {text.home.makingCare}
        </Link>
      ) : undefined,
  }));
  return (
    <section aria-labelledby="home-making" className="flex flex-col gap-6">
      <SectionHead id="home-making" title={text.home.makingTitle} />
      <MakingStrip steps={steps} />
    </section>
  );
}
