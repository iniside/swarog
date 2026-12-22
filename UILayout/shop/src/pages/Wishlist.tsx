import { useState } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { Switch } from '@kovan/ds/components/Choice';
import { Skeleton } from '@kovan/ds/components/Feedback';
import { Textarea } from '@kovan/ds/components/Field';
import { useToast } from '@kovan/ds/components/Overlay';
import { catalog } from '../api/catalog';
import { minPrice, totalStock } from '../lib/family';
import type { Family } from '../api/contract/catalog';
import { Empty, StateView } from '../app/StateView';
import { FamilyLine } from '../features/browse/CartParts';
import { useQuickAdd } from '../features/browse/quickAdd';
import { useStock } from '../features/priceStock';
import { useT, useText } from '../i18n';
import { browseText } from '../i18n/browse';
import { cartMoreText } from '../i18n/cartMore';
import { useAsync } from '../lib/useAsync';
import { useLists } from '../state/lists';

function ListSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="flex flex-col gap-4">
      {[0, 1, 2].map((n) => (
        <Skeleton key={n} className="h-40 w-full" />
      ))}
    </div>
  );
}

function WishActions({ family, index }: { family: Family; index: number }) {
  const { pick } = useT();
  const text = useText(browseText);
  const more = useText(cartMoreText);
  const lists = useLists();
  const toast = useToast();
  const quickAdd = useQuickAdd();
  const name = pick(family.name);
  const inStock = family.variants.find((v) => v.stock > 0);
  const watchId = family.variants[0]?.product_id ?? family.id;
  const remove = () => {
    lists.toggleWish(family.id);
    toast({ tone: 'info', title: text.wish.removed(name), actionLabel: text.quick.undo, onAction: () => useLists.getState().wishAt(family.id, index) });
  };
  return (
    <div className="flex w-full flex-col gap-3 md:items-end">
      <div className="flex flex-wrap gap-2 md:justify-end">
        {inStock ? (
          family.variants.length > 1 ? (
            <Link to={`/product/${family.id}`} className={buttonClass({ variant: 'primary', size: 'sm', className: 'focus-ring' })}>
              {text.wish.choose}
            </Link>
          ) : (
            <Button size="sm" onClick={() => quickAdd(inStock.product_id, 1, () => useLists.getState().toggleWish(family.id))}>
              {text.wish.move}
            </Button>
          )
        ) : (
          <span className="type-small text-muted">{more.wishSoldOut}</span>
        )}
        <Button variant="ghost" size="sm" aria-label={text.wish.removeFor(name)} onClick={remove}>
          {text.wish.remove}
        </Button>
      </div>
      <fieldset className="flex flex-col gap-1">
        <legend className="sr-only">{`${more.alertsLabel}: ${name}`}</legend>
        <Switch label={text.wish.priceAlert} checked={lists.priceAlerts.includes(family.id)} onChange={() => lists.togglePriceAlert(family.id)} />
        {inStock ? null : (
          <Switch
            label={text.wish.stockAlert}
            hint={lists.stockAlerts.includes(watchId) ? text.wish.stockAlertOn : undefined}
            checked={lists.stockAlerts.includes(watchId)}
            onChange={() => lists.toggleStockAlert(watchId)}
          />
        )}
      </fieldset>
    </div>
  );
}

function WishContent({ all }: { all: Family[] }) {
  const { t, pick, money, unit } = useT();
  const text = useText(browseText);
  const toast = useToast();
  const stock = useStock();
  const ids = useLists((s) => s.wishlist);
  const [fallback, setFallback] = useState(false);
  const saved = ids.flatMap((id) => all.find((f) => f.id === id) ?? []);

  if (saved.length === 0) {
    return (
      <Empty
        title={text.wish.emptyTitle}
        body={text.wish.emptyBody}
        action={
          <Link to="/products" className={buttonClass({ variant: 'primary', size: 'lg', className: 'focus-ring' })}>
            {text.wish.browse}
          </Link>
        }
      />
    );
  }

  const summary = [text.wish.shareHead, ...saved.map((f) => `- ${pick(f.name)}: ${f.variants.length > 1 ? `${t.product.from} ` : ''}${money(unit(minPrice(f)))} (${stock(totalStock(f)).label})`)].join('\n');
  const share = async () => {
    try {
      if (!navigator.clipboard) throw new Error('clipboard');
      await navigator.clipboard.writeText(summary);
      setFallback(false);
      toast({ tone: 'success', title: text.wish.copied });
    } catch {
      setFallback(true);
      toast({ tone: 'warning', title: text.wish.copyFailed });
    }
  };

  return (
    <div className="flex flex-col gap-6">
      <div className="flex flex-wrap items-center justify-between gap-4">
        <p aria-live="polite" className="type-body text-muted">
          {text.wish.count(saved.length)}
        </p>
        <Button variant="secondary" size="sm" onClick={() => void share()}>
          {text.wish.share}
        </Button>
      </div>
      {fallback ? <Textarea label={text.wish.shareLabel} hint={text.wish.copyFailed} readOnly rows={Math.min(10, saved.length + 2)} value={summary} onFocus={(event) => event.target.select()} /> : null}
      <ul className="flex flex-col gap-4">
        {saved.map((family) => (
          <li key={family.id}>
            <FamilyLine family={family} actions={<WishActions family={family} index={ids.indexOf(family.id)} />} />
          </li>
        ))}
      </ul>
    </div>
  );
}

export function Wishlist() {
  const text = useText(browseText);
  const state = useAsync(() => catalog.families(), []);
  return (
    <div className="flex flex-col gap-8">
      <h1 className="type-display-xl">{text.wish.title}</h1>
      <StateView state={state} reload={state.reload} skeleton={<ListSkeleton />}>
        {(all) => <WishContent all={all} />}
      </StateView>
    </div>
  );
}
