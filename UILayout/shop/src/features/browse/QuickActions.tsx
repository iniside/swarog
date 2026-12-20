import { useNavigate } from 'react-router';
import { GitCompareArrows, Heart, Plus } from 'lucide-react';
import { useToast } from '@kovan/ds/components/Overlay';
import { cx } from '@kovan/ds/lib/cx';
import { Link } from 'react-router';
import { totalStock } from '../../api/catalog';
import type { Family } from '../../api/contract/catalog';
import { useT, useText } from '../../i18n';
import { browseText } from '../../i18n/browse';
import { useLists } from '../../state/lists';
import { useQuickAdd } from './quickAdd';

const icon = 'focus-ring flex size-11 items-center justify-center rounded-skin border-skin transition motion-strike';

export function WishButton({ family }: { family: Family }) {
  const { pick } = useT();
  const text = useText(browseText);
  const toast = useToast();
  const on = useLists((s) => s.wishlist.includes(family.id));
  const toggle = useLists((s) => s.toggleWish);
  const name = pick(family.name);
  return (
    <button
      type="button"
      aria-pressed={on}
      aria-label={on ? text.quick.unwishFor(name) : text.quick.wishFor(name)}
      onClick={() => {
        toggle(family.id);
        toast({ tone: on ? 'neutral' : 'success', title: on ? text.quick.unwished : text.quick.wished, body: name, ttlMs: 3000 });
      }}
      className={cx(icon, on ? 'border-accent text-accent' : 'border-line text-muted hover:border-text hover:text-text')}
    >
      <Heart aria-hidden="true" className={cx('size-5', on && 'fill-current')} />
    </button>
  );
}

export function CompareButton({ family }: { family: Family }) {
  const { pick } = useT();
  const text = useText(browseText);
  const toast = useToast();
  const navigate = useNavigate();
  const on = useLists((s) => s.compare.includes(family.id));
  const toggle = useLists((s) => s.toggleCompare);
  return (
    <button
      type="button"
      aria-pressed={on}
      aria-label={text.quick.compareFor(pick(family.name))}
      onClick={() => {
        if (!toggle(family.id).ok) toast({ tone: 'warning', title: text.quick.compareFull, actionLabel: text.quick.compareOpen, onAction: () => navigate('/compare') });
      }}
      className={cx(icon, on ? 'border-accent bg-accent text-on-accent' : 'border-line text-muted hover:border-text hover:text-text')}
    >
      <GitCompareArrows aria-hidden="true" className="size-5" />
    </button>
  );
}

export function QuickAddButton({ family }: { family: Family }) {
  const { t, pick } = useT();
  const text = useText(browseText);
  const add = useQuickAdd();
  const single = family.variants.length === 1 ? family.variants[0] : undefined;
  if (!single) {
    return (
      <Link to={`/product/${family.id}`} className="focus-ring inline-flex min-h-11 items-center rounded-skin border-skin border-line px-3 type-small font-semibold transition motion-strike hover:border-text">
        {text.quick.choose}
      </Link>
    );
  }
  const out = totalStock(family) === 0;
  return (
    <button
      type="button"
      disabled={out}
      aria-label={out ? `${pick(family.name)}: ${t.product.out}` : text.quick.addFor(pick(family.name))}
      onClick={() => add(single.product_id)}
      className="focus-ring inline-flex min-h-11 items-center gap-1 rounded-skin border-skin border-accent bg-accent px-3 type-small font-semibold text-on-accent transition motion-strike hover:shadow-glow disabled:cursor-not-allowed disabled:border-line disabled:bg-transparent disabled:text-muted"
    >
      <Plus aria-hidden="true" className="size-4" />
      {out ? t.product.out : text.quick.add}
    </button>
  );
}

export function QuickActions({ family }: { family: Family }) {
  return (
    <>
      <QuickAddButton family={family} />
      <span className="ml-auto flex gap-2">
        <CompareButton family={family} />
        <WishButton family={family} />
      </span>
    </>
  );
}
