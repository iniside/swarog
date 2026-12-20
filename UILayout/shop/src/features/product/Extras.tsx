import { useId } from 'react';
import type { ReactNode } from 'react';
import { ShoppingCart } from 'lucide-react';
import { BundleCard } from '@kovan/ds/components/Bundle';
import { Button } from '@kovan/ds/components/Button';
import { useToast } from '@kovan/ds/components/Overlay';
import { catalog, findVariantSync } from '../../api/catalog';
import type { Bundle, Family, Recommendation } from '../../api/contract/catalog';
import { GridSkeleton } from '../../app/StateView';
import { useT, useText } from '../../i18n';
import { productExtrasText } from '../../i18n/productExtras';
import type { Async } from '../../lib/useAsync';
import { useAsync } from '../../lib/useAsync';
import { useCart } from '../../state/cart';
import { emit } from '../../state/hood';
import { useLists } from '../../state/lists';
import { FamilyCard } from '../FamilyCard';

const KINDS: Recommendation['kind'][] = ['goes_with', 'also_bought', 'similar'];
const RECENT_MAX = 4;

function Section({ title, lead, children }: { title: string; lead?: string; children: ReactNode }) {
  const id = useId();
  return (
    <section aria-labelledby={id} className="flex flex-col gap-6">
      <div className="flex flex-col gap-1">
        <h2 id={id} className="type-heading">
          {title}
        </h2>
        {lead && <p className="type-body text-muted">{lead}</p>}
      </div>
      {children}
    </section>
  );
}

function Quiet({ message, retry, onRetry }: { message: string; retry: string; onRetry: () => void }) {
  return (
    <div className="flex flex-wrap items-center gap-3 rounded-skin border-skin border-dashed border-line p-4">
      <p className="type-small text-muted">{message}</p>
      <Button variant="ghost" size="sm" onClick={onRetry}>
        {retry}
      </Button>
    </div>
  );
}

function sectionState<T>(state: Async<T>, empty: (data: T) => boolean): 'loading' | 'error' | 'empty' | 'ready' {
  if (state.status === 'loading') return 'loading';
  if (state.status === 'error') return 'error';
  return empty(state.data) ? 'empty' : 'ready';
}

function BundleOffer({ bundle, family }: { bundle: Bundle; family: Family }) {
  const x = useText(productExtrasText);
  const { pick, money, unit } = useT();
  const toast = useToast();
  const parts = bundle.product_ids.map((id) => ({ id, found: findVariantSync(id) })).filter((p) => p.found);
  if (parts.length < 2) return null;
  const list = parts.reduce((sum, p) => sum + unit(p.found!.variant.price), 0);
  const price = Math.round((list * (100 - bundle.discount_percent)) / 100);

  const addAll = () => {
    const cart = useCart.getState();
    const before = cart.items.map((item) => ({ ...item }));
    const added: string[] = [];
    const refused: { id: string; name: string; reason: 'stock' | 'source' | 'other' }[] = [];
    for (const p of parts) {
      const name = pick(p.found!.family.name);
      const result = useCart.getState().add(p.id, 1);
      if (result.ok) {
        useCart.getState().setBundle(p.id, { id: bundle.id, percent: bundle.discount_percent });
        added.push(p.id);
      } else {
        refused.push({ id: p.id, name, reason: result.reason ?? 'other' });
      }
    }
    const lines = refused.map((r) => (r.reason === 'stock' ? x.refusedStock(r.name) : r.reason === 'source' ? x.refusedSource(r.name) : x.refusedOther(r.name)));
    toast({
      title: refused.length === 0 ? x.toastAll(added.length) : added.length === 0 ? x.toastNone : x.toastPartial(added.length, parts.length),
      body: refused.length === 0 ? x.bodyAll : lines.join(' '),
      tone: refused.length === 0 ? 'success' : added.length === 0 ? 'danger' : 'warning',
      actionLabel: added.length > 0 ? x.undo : undefined,
      onAction: added.length > 0 ? () => useCart.getState().replace(before) : undefined,
    });
    if (added.length > 0) {
      emit({
        name: 'cart.bundle_added',
        plain: { en: productExtrasText.en.hood, pl: productExtrasText.pl.hood },
        source: 'shop',
        destination: 'swarog',
        path: ['shop', 'swarog'],
        payload: { bundle_id: bundle.id, discount_percent: bundle.discount_percent, added, refused: refused.map((r) => ({ product_id: r.id, reason: r.reason })) },
        proposed: true,
      });
    }
  };

  return (
    <BundleCard
      title={pick(bundle.name)}
      blurb={pick(bundle.blurb)}
      pieces={parts.map((p) => {
        const stock = p.found!.variant.stock;
        const current = p.found!.family.id === family.id;
        return {
          key: p.id,
          name: pick(p.found!.family.name),
          shape: p.found!.family.shape,
          current,
          note: stock === 0 ? x.out : stock <= 3 ? x.low(stock) : current ? x.thisOne : undefined,
        };
      })}
      listPrice={money(list)}
      listLabel={x.listLabel}
      price={money(price)}
      priceLabel={x.priceLabel}
      saving={x.saving(money(list - price), bundle.discount_percent)}
      action={
        <Button variant="primary" onClick={addAll} iconStart={<ShoppingCart aria-hidden="true" className="size-5" />}>
          {x.addSet(parts.length)}
        </Button>
      }
    />
  );
}

function Sets({ family }: { family: Family }) {
  const x = useText(productExtrasText);
  const state = useAsync(() => catalog.bundles(family.id), [family.id]);
  const view = sectionState(state, (rows) => rows.filter((b) => b.product_ids.length > 1).length === 0);
  if (view === 'empty') return null;
  return (
    <Section title={x.setsTitle} lead={x.setsLead}>
      {view === 'loading' && <GridSkeleton count={2} />}
      {view === 'error' && <Quiet message={x.errorSets} retry={x.retry} onRetry={state.reload} />}
      {view === 'ready' && state.status === 'ready' && (
        <div className="grid gap-4 lg:grid-cols-2">
          {state.data.map((bundle) => (
            <BundleOffer key={bundle.id} bundle={bundle} family={family} />
          ))}
        </div>
      )}
    </Section>
  );
}

function Recommendations({ family }: { family: Family }) {
  const x = useText(productExtrasText);
  const { pick } = useT();
  const state = useAsync(() => Promise.all([catalog.recommendations(family.id), catalog.families()]), [family.id]);
  const view = sectionState(state, ([recs, all]) => !recs.some((r) => r.family_id !== family.id && all.some((f) => f.id === r.family_id)));
  if (view === 'empty') return null;
  return (
    <Section title={x.recsTitle}>
      {view === 'loading' && <GridSkeleton count={4} />}
      {view === 'error' && <Quiet message={x.errorRecs} retry={x.retry} onRetry={state.reload} />}
      {view === 'ready' &&
        state.status === 'ready' &&
        KINDS.map((kind) => {
          const [recs, all] = state.data;
          const rows = recs
            .filter((r) => r.kind === kind && r.family_id !== family.id)
            .map((r) => ({ rec: r, fam: all.find((f) => f.id === r.family_id) }))
            .filter((r): r is { rec: Recommendation; fam: Family } => Boolean(r.fam));
          if (rows.length === 0) return null;
          return (
            <div key={kind} className="flex flex-col gap-4">
              <h3 className="type-title text-muted">{x.kinds[kind]}</h3>
              <ul className="grid grid-cols-2 gap-4 lg:grid-cols-4">
                {rows.map(({ rec, fam }) => (
                  <li key={fam.id}>
                    <FamilyCard family={fam} reason={pick(rec.reason)} />
                  </li>
                ))}
              </ul>
            </div>
          );
        })}
    </Section>
  );
}

function Recent({ family }: { family: Family }) {
  const x = useText(productExtrasText);
  const recent = useLists((s) => s.recent);
  const ids = recent.filter((id) => id !== family.id).slice(0, RECENT_MAX);
  const key = ids.join(',');
  const state = useAsync(() => (ids.length === 0 ? Promise.resolve([] as Family[]) : catalog.families()), [key]);
  const view = sectionState(state, (all) => !ids.some((id) => all.some((f) => f.id === id)));
  if (ids.length === 0 || view === 'empty') return null;
  return (
    <Section title={x.recentTitle}>
      {view === 'loading' && <GridSkeleton count={ids.length} />}
      {view === 'error' && <Quiet message={x.errorRecent} retry={x.retry} onRetry={state.reload} />}
      {view === 'ready' && state.status === 'ready' && (
        <ul className="grid grid-cols-2 gap-4 lg:grid-cols-4">
          {ids
            .map((id) => state.data.find((f) => f.id === id))
            .filter((f): f is Family => Boolean(f))
            .map((f) => (
              <li key={f.id}>
                <FamilyCard family={f} />
              </li>
            ))}
        </ul>
      )}
    </Section>
  );
}

export function ProductExtras({ family }: { family: Family }) {
  return (
    <div className="flex flex-col gap-16">
      <Sets family={family} />
      <Recommendations family={family} />
      <Recent family={family} />
    </div>
  );
}
