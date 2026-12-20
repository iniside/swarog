import { useMemo, useState } from 'react';
import { useNavigate } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Panel } from '@kovan/ds/components/Business';
import { Switch } from '@kovan/ds/components/Choice';
import { Input, SearchField, Select } from '@kovan/ds/components/Field';
import { Badge, Skeleton } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { DataTable } from '@kovan/ds/components/Structure';
import type { Column } from '@kovan/ds/components/Structure';
import { catalog } from '../../api/catalog';
import type { Category, Family, Variant } from '../../api/contract/catalog';
import { Empty, StateView } from '../../app/StateView';
import { orderText } from '../../features/b2b/orderText';
import { QUANTITY_BREAKS, listNet, withBreak, yourGross, yourNet } from '../../features/b2b/pricing';
import { useText, useT } from '../../i18n';
import { useAsync } from '../../lib/useAsync';
import { useCart } from '../../state/cart';
import { emit } from '../../state/hood';
import { useSettings } from '../../state/settings';

interface Row {
  family: Family;
  variant: Variant;
  sku: string;
  name: string;
  options: string;
  search: string;
}

const breakFor = (qty: number) => [...QUANTITY_BREAKS].reverse().find((b) => qty >= b.min);

function CatalogueSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="flex flex-col gap-3">
      <Skeleton className="h-11 w-full" />
      {Array.from({ length: 8 }, (_, i) => (
        <Skeleton key={i} className="h-12 w-full" />
      ))}
    </div>
  );
}

function Table({ families, categories }: { families: Family[]; categories: Category[] }) {
  const x = useText(orderText).catalogue;
  const { money, pick } = useT();
  const hood = useSettings((s) => s.hood);
  const cart = useCart();
  const toast = useToast();
  const navigate = useNavigate();
  const goCart = useText(orderText).bulk.goCart;
  const [category, setCategory] = useState('');
  const [query, setQuery] = useState('');
  const [gross, setGross] = useState(false);
  const [qty, setQty] = useState<Record<string, string>>({});

  const all = useMemo<Row[]>(
    () =>
      families.flatMap((family) =>
        family.variants.map((variant) => {
          const labels = Object.entries(variant.options)
            .map(([axis, value]) => family.axes.find((a) => a.id === axis)?.options.find((o) => o.value === value)?.label)
            .filter((label) => label !== undefined)
            .map((label) => pick(label));
          const name = pick(family.name);
          const options = labels.length > 0 ? labels.join(' · ') : x.standard;
          return { family, variant, sku: variant.product_id, name, options, search: `${variant.product_id} ${name} ${options}`.toLowerCase() };
        }),
      ),
    [families, pick, x.standard],
  );

  const needle = query.trim().toLowerCase();
  const rows = all.filter((r) => (category === '' || r.family.category === category) && (needle === '' || r.search.includes(needle)));
  const quantityOf = (sku: string) => {
    const n = Number.parseInt(qty[sku] ?? '', 10);
    return Number.isFinite(n) && n > 0 ? n : 0;
  };
  const listPrice = (r: Row) => (gross ? r.variant.price : listNet(r.variant.price));
  const basePrice = (r: Row) => (gross ? yourGross(r.variant.price) : yourNet(r.variant.price));
  const unitPrice = (r: Row) => {
    const b = breakFor(quantityOf(r.sku));
    return b ? withBreak(basePrice(r), b.percent) : basePrice(r);
  };
  const inCart = (sku: string) => cart.items.find((i) => i.product_id === sku)?.quantity ?? 0;
  const chosen = all.filter((r) => quantityOf(r.sku) > 0);

  const addRows = (picked: Row[]) => {
    const added: Row[] = [];
    const refused: string[] = [];
    let source = false;
    for (const row of picked) {
      const wanted = Math.max(1, quantityOf(row.sku));
      const result = cart.add(row.sku, wanted);
      if (result.ok) added.push(row);
      else if (result.reason === 'source') source = true;
      else refused.push(x.refusedStock(`${row.name} (${row.options})`, Math.max(0, row.variant.stock - inCart(row.sku))));
    }
    if (source) refused.push(x.refusedSource);
    emit({
      name: 'erp.stock_checked',
      plain: { en: 'The shop checked the chosen rows against live warehouse stock', pl: 'Sklep sprawdził wybrane wiersze ze stanem magazynu' },
      source: 'shop',
      destination: 'odoo',
      path: ['shop', 'swarog', 'odoo'],
      payload: { lines: picked.map((r) => ({ product_id: r.sku, quantity: Math.max(1, quantityOf(r.sku)) })), added: added.map((r) => r.sku) },
      proposed: false,
    });
    if (added.length > 0) {
      setQty((current) => {
        const next = { ...current };
        for (const row of added) delete next[row.sku];
        return next;
      });
      toast({ tone: refused.length > 0 ? 'warning' : 'success', title: x.added(added.length), body: refused.length > 0 ? refused.join(' ') : undefined, actionLabel: goCart, onAction: () => navigate('/cart') });
    } else if (refused.length > 0) {
      toast({ tone: 'danger', title: refused[0], body: refused.slice(1).join(' ') || undefined });
    }
  };

  const columns: Column<Row>[] = [
    { key: 'sku', header: x.sku, cell: (r) => <span className="type-mono">{r.sku}</span>, sort: (a, b) => a.sku.localeCompare(b.sku) },
    {
      key: 'product',
      header: x.product,
      cell: (r) => (
        <span className="flex flex-wrap items-center gap-2 font-semibold">
          {r.name}
          {r.family.source === 'partner' ? <Badge tone="info">{x.partner}</Badge> : null}
        </span>
      ),
      sort: (a, b) => a.name.localeCompare(b.name),
    },
    { key: 'variant', header: x.variant, cell: (r) => <span className="text-muted">{r.options}</span>, sort: (a, b) => a.options.localeCompare(b.options) },
    { key: 'list', header: gross ? x.listGross : x.listNet, align: 'right', cell: (r) => <span className="text-muted">{money(listPrice(r))}</span>, sort: (a, b) => listPrice(a) - listPrice(b) },
    {
      key: 'yours',
      header: x.yours,
      align: 'right',
      cell: (r) => {
        const b = breakFor(quantityOf(r.sku));
        return (
          <span className="flex flex-col items-end">
            <span className="font-semibold">{money(unitPrice(r))}</span>
            {b ? <span className="type-caption text-accent">{x.breakAt(b.min, `−${b.percent}%`)}</span> : null}
          </span>
        );
      },
      sort: (a, b) => unitPrice(a) - unitPrice(b),
    },
    {
      key: 'stock',
      header: x.stock,
      align: 'right',
      cell: (r) => (
        <HoodMarker on={hood} label="erp.stock">
          {r.family.kind === 'service' ? (
            <span className="text-muted">{x.service}</span>
          ) : r.variant.stock === 0 ? (
            <span className="text-danger">{x.soldOut}</span>
          ) : (
            <span className={r.variant.stock <= 3 ? 'text-warning' : undefined}>{r.variant.stock}</span>
          )}
        </HoodMarker>
      ),
      sort: (a, b) => a.variant.stock - b.variant.stock,
    },
    {
      key: 'qty',
      header: x.qty,
      cell: (r) => (
        <Input
          label={x.qtyFor(`${r.name} (${r.options})`)}
          hideLabel
          type="number"
          inputMode="numeric"
          min={0}
          max={r.family.kind === 'service' ? undefined : r.variant.stock}
          disabled={r.family.kind !== 'service' && r.variant.stock === 0}
          value={qty[r.sku] ?? ''}
          onChange={(e) => setQty((current) => ({ ...current, [r.sku]: e.target.value }))}
          className="w-24"
        />
      ),
    },
    {
      key: 'add',
      header: x.add,
      cell: (r) => (
        <Button size="sm" variant="secondary" aria-label={x.addFor(`${r.name} (${r.options})`)} disabled={r.family.kind !== 'service' && r.variant.stock === 0} onClick={() => addRows([r])}>
          {x.add}
        </Button>
      ),
    },
  ];

  return (
    <div className="flex flex-col gap-6">
      <div className="grid gap-6 lg:grid-cols-3">
        <div className="flex flex-col gap-4 lg:col-span-2">
          <div className="grid gap-4 sm:grid-cols-2">
            <Select label={x.category} value={category} onChange={(e) => setCategory(e.target.value)} options={[{ value: '', label: x.all }, ...categories.map((c) => ({ value: c.id, label: pick(c.name) }))]} />
            <div className="flex flex-col justify-end">
              <SearchField label={x.search} placeholder={x.search} value={query} onChange={(e) => setQuery(e.target.value)} />
            </div>
          </div>
          <Switch label={x.gross} checked={gross} onChange={(e) => setGross(e.target.checked)} />
        </div>
        <Panel title={x.breaks}>
          <p className="type-small text-muted">{x.breaksBody}</p>
          <ul className="flex flex-col gap-1 tabular-nums">
            {QUANTITY_BREAKS.map((b) => (
              <li key={b.min} className="flex justify-between gap-4 border-t border-line pt-1 type-small">
                <span>{`${b.min}+`}</span>
                <span className="font-semibold text-accent">{`−${b.percent}%`}</span>
              </li>
            ))}
          </ul>
        </Panel>
      </div>
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-skin border-skin border-line bg-raised p-4">
        <p aria-live="polite" className="type-small text-muted">
          {x.results(rows.length)} · {x.selectedHint}
        </p>
        <div className="flex flex-wrap gap-2">
          <Button variant="ghost" size="sm" disabled={chosen.length === 0} onClick={() => setQty({})}>
            {x.clearQty}
          </Button>
          <Button size="sm" disabled={chosen.length === 0} onClick={() => addRows(chosen)}>
            {x.addSelected(chosen.length)}
          </Button>
        </div>
      </div>
      {rows.length === 0 ? <Empty title={x.emptyTitle} body={x.emptyBody} /> : <DataTable columns={columns} rows={rows} rowKey={(r) => r.sku} caption={x.caption} />}
    </div>
  );
}

export function Catalogue() {
  const x = useText(orderText).catalogue;
  const state = useAsync(() => Promise.all([catalog.families(), catalog.categories()]), []);
  return (
    <div className="flex flex-col gap-8">
      <header className="flex max-w-3xl flex-col gap-2">
        <h1 className="type-display-xl">{x.title}</h1>
        <p className="type-body-lg text-muted">{x.lead}</p>
      </header>
      <StateView state={state} reload={state.reload} skeleton={<CatalogueSkeleton />}>
        {([families, categories]) => (families.length === 0 ? <Empty title={x.emptyTitle} body={x.emptyBody} /> : <Table families={families} categories={categories} />)}
      </StateView>
    </div>
  );
}
