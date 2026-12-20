import { useState } from 'react';
import { Link } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { useToast } from '@kovan/ds/components/Overlay';
import { AgentSuggestion, DiffRow } from '@kovan/ds/components/Platform';
import type { Family, Text, Variant } from '../../api/contract/catalog';
import { findVariantSync } from '../../api/catalog';
import { families } from '../../api/mock/seed/catalog';
import { useText, useT } from '../../i18n';
import { agentCareText } from '../../i18n/agentCare';
import { useCart } from '../../state/cart';
import type { CartItem } from '../../state/cart';
import { resolveGone } from '../../state/checkout';
import { emit } from '../../state/hood';

type Props = { reason: 'expiring' | 'gone'; product_id?: string; onResolved?: () => void };

export function CheckoutRescue({ reason, product_id, onResolved }: Props) {
  if (reason === 'expiring') return <Expiring onResolved={onResolved} />;
  if (!product_id) return null;
  return <Gone product_id={product_id} onResolved={onResolved} />;
}

function Expiring({ onResolved }: { onResolved?: () => void }) {
  const x = useText(agentCareText).rescue;
  const [kept, setKept] = useState(false);
  const keep = () => {
    emit({
      name: 'checkout.reservation_extended',
      plain: { en: agentCareText.en.rescue.keptPlain, pl: agentCareText.pl.rescue.keptPlain },
      source: 'shop',
      destination: 'swarog',
      path: ['shop', 'swarog', 'odoo'],
      payload: { extend_by_minutes: 10, requested_by: 'agent' },
      proposed: true,
    });
    setKept(true);
    onResolved?.();
  };
  if (kept) {
    return (
      <p role="status" className="rounded-skin border-skin border-success bg-surface p-4 type-small">
        {x.kept}
      </p>
    );
  }
  return (
    <AgentSuggestion
      title={x.expiringTitle}
      reason={x.expiringReason}
      actions={
        <>
          <Link to="/checkout/payment" className={buttonClass({ variant: 'primary', size: 'sm' })}>
            {x.toPayment}
          </Link>
          <Button variant="secondary" size="sm" onClick={keep}>
            {x.keep}
          </Button>
        </>
      }
    />
  );
}

interface Pick {
  family: Family;
  variant: Variant;
}

function variantName(family: Family, variant: Variant): Text {
  const opts = family.axes.map((axis) => axis.options.find((o) => o.value === variant.options[axis.id])?.label).filter((l): l is Text => !!l);
  if (opts.length === 0) return family.name;
  return { en: `${family.name.en}, ${opts.map((o) => o.en).join(', ')}`, pl: `${family.name.pl}, ${opts.map((o) => o.pl).join(', ')}` };
}

function nearest(candidates: Pick[], price: number): Pick | undefined {
  return [...candidates].sort((a, b) => Math.abs(a.variant.price - price) - Math.abs(b.variant.price - price))[0];
}

function findSubstitute(product_id: string): Pick | undefined {
  const found = findVariantSync(product_id);
  if (!found) return undefined;
  const { family, variant } = found;
  const sameFamily = family.variants.filter((v) => v.product_id !== product_id && v.stock > 0).map((v) => ({ family, variant: v }));
  const inFamily = nearest(sameFamily, variant.price);
  if (inFamily) return inFamily;
  const sameCategory = families
    .filter((f) => f.id !== family.id && f.category === family.category && f.kind === 'product' && f.source === 'own')
    .flatMap((f) => f.variants.filter((v) => v.stock > 0).map((v) => ({ family: f, variant: v })));
  return nearest(sameCategory, variant.price);
}

function Gone({ product_id, onResolved }: { product_id: string; onResolved?: () => void }) {
  const x = useText(agentCareText).rescue;
  const { pick, money } = useT();
  const toast = useToast();
  const [done, setDone] = useState<string>();
  const found = findVariantSync(product_id);
  if (!found) return null;
  const gone = variantName(found.family, found.variant);
  const sub = findSubstitute(product_id);
  const subName = sub ? variantName(sub.family, sub.variant) : undefined;

  const snapshot = (): CartItem[] => useCart.getState().items.map((i) => ({ ...i }));
  const undoTo = (items: CartItem[]) => () => {
    useCart.getState().replace(items);
    setDone(x.undone);
  };

  const swap = () => {
    if (!sub || !subName) return;
    const before = snapshot();
    const index = before.findIndex((i) => i.product_id === product_id);
    const line = before[index];
    const quantity = Math.min(line?.quantity ?? 1, sub.variant.stock);
    resolveGone(product_id);
    useCart.getState().insertAt({ product_id: sub.variant.product_id, quantity, gift_wrap: line?.gift_wrap }, Math.max(0, index));
    emit({
      name: 'agent.substitute_swapped',
      plain: { en: agentCareText.en.rescue.swapPlain, pl: agentCareText.pl.rescue.swapPlain },
      source: 'shop',
      destination: 'swarog',
      path: ['shop', 'swarog', 'odoo'],
      payload: { removed: product_id, added: sub.variant.product_id, quantity, reserve: true },
      proposed: true,
    });
    const capped = line && quantity < line.quantity ? ` ${x.capped(quantity)}` : '';
    setDone(`${x.swapped(pick(subName))}.${capped}`);
    toast({ title: x.swapped(pick(subName)), body: capped.trim() || undefined, tone: 'success', actionLabel: x.undo, onAction: undoTo(before) });
    onResolved?.();
  };

  const remove = () => {
    const before = snapshot();
    resolveGone(product_id);
    emit({
      name: 'agent.sold_out_removed',
      plain: { en: agentCareText.en.rescue.removePlain, pl: agentCareText.pl.rescue.removePlain },
      source: 'shop',
      destination: 'swarog',
      path: ['shop', 'swarog'],
      payload: { removed: product_id },
      proposed: true,
    });
    setDone(x.removed(pick(gone)));
    toast({ title: x.removed(pick(gone)), tone: 'neutral', actionLabel: x.undo, onAction: undoTo(before) });
    onResolved?.();
  };

  if (done) {
    return (
      <p role="status" className="rounded-skin border-skin border-line bg-surface p-4 type-small">
        {done}
      </p>
    );
  }

  const see = (
    <Link to={`/product/${found.family.id}`} className={buttonClass({ variant: 'ghost', size: 'sm' })}>
      {x.see}
    </Link>
  );

  if (!sub || !subName) {
    return (
      <AgentSuggestion
        title={x.goneTitle(pick(gone))}
        reason={x.goneNone(pick(gone))}
        actions={
          <>
            <Button variant="primary" size="sm" onClick={remove}>
              {x.remove}
            </Button>
            {see}
          </>
        }
      />
    );
  }

  return (
    <div className="flex flex-col gap-2">
      <AgentSuggestion
        title={x.goneTitle(pick(gone))}
        reason={x.goneReason(pick(gone))}
        actions={
          <>
            <Button variant="primary" size="sm" onClick={swap}>
              {x.swap}
            </Button>
            <Button variant="secondary" size="sm" onClick={remove}>
              {x.remove}
            </Button>
            {see}
          </>
        }
      />
      <ul aria-label={x.changed} className="rounded-skin border-skin border-line bg-surface px-4">
        <DiffRow kind="changed" kindLabel={x.changed} label={`${pick(gone)} → ${pick(subName)}`} before={money(found.variant.price)} after={money(sub.variant.price)} />
      </ul>
    </div>
  );
}
