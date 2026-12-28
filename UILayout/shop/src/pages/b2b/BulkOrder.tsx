import { useMemo, useState } from 'react';
import { Link, useNavigate, useSearchParams } from 'react-router';
import { Button } from '@kovan/ds/components/Button';
import { Panel, SkuPasteBox } from '@kovan/ds/components/Business';
import { Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { useToast } from '@kovan/ds/components/Overlay';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { catalog, findVariantSync } from '../../api/catalog';
import type { Family } from '../../api/contract/catalog';
import { Empty, StateView } from '../../app/StateView';
import { BulkLines, useLineMarks } from '../../features/b2b/BulkLines';
import type { LineActions } from '../../features/b2b/BulkLines';
import { orderText } from '../../features/b2b/orderText';
import { lowerLine, parseList, replaceLine, sampleLists } from '../../features/b2b/parse';
import type { ParsedLine } from '../../features/b2b/parse';
import { pieceNet, vatOf } from '../../features/b2b/pricing';
import { useB2b } from '../../api/b2b';
import { useText, useT } from '../../i18n';
import { useAsync } from '../../lib/useAsync';
import { useCart } from '../../state/cart';
import { useSession } from '../../state/session';
import { emit } from '../../state/hood';
import { useSettings } from '../../state/settings';

function BulkSkeleton() {
  const { t } = useT();
  return (
    <div role="status" aria-label={t.state.loading} className="grid gap-8 lg:grid-cols-5">
      <Skeleton className="h-72 w-full lg:col-span-2" />
      <div className="flex flex-col gap-3 lg:col-span-3">
        {Array.from({ length: 5 }, (_, i) => (
          <Skeleton key={i} className="h-12 w-full" />
        ))}
      </div>
    </div>
  );
}

function Workbench({ families }: { families: Family[] }) {
  const x = useText(orderText).bulk;
  const { money, lang } = useT();
  const hood = useSettings((s) => s.hood);
  const toast = useToast();
  const navigate = useNavigate();
  const cart = useCart();
  const [params, setParams] = useSearchParams();
  /** What the demo shows of a shop that is slow, does not answer or refuses. */
  const state = params.get('state');
  const checking = state === 'checking' || state === 'failed';
  const priced = !checking && state !== 'no-prices';
  const retry = (
    <Button variant="secondary" size="sm" onClick={() => setParams({}, { replace: true })}>
      {x.retry}
    </Button>
  );
  const samples = useMemo(() => sampleLists(families, lang), [families, lang]);
  const [text, setText] = useState(() => {
    const sample = params.get('sample');
    return sample === 'errors' || sample === 'clean' || sample === 'more' ? samples[sample] : '';
  });
  const inCart = (id: string) => cart.items.find((i) => i.product_id === id)?.quantity ?? 0;
  const lines = parseList(text, families, inCart);
  const marks = useLineMarks()(lines);
  const own = lines.filter((l) => l.family?.source !== 'partner');
  const partner = lines.filter((l) => l.family?.source === 'partner');
  const ready = own.filter((l) => l.check.kind === 'ok');
  const problems = lines.filter((l) => l.check.kind !== 'ok' && l.check.kind !== 'merged');
  const partnerReady = partner.filter((l) => l.check.kind === 'ok');
  const net = ready.reduce((s, l) => s + pieceNet(l.variant!.price, l.quantity) * l.quantity, 0);
  const cartHasOwn = cart.items.some((i) => findVariantSync(i.product_id)?.family.source === 'own');

  const actions: LineActions = {
    lower: (line) => setText((current) => lowerLine(current, line, parseList(current, families, inCart))),
    replace: (line, code) => setText((current) => replaceLine(current, line.index, `${code} ${line.quantity > 0 ? line.quantity : 1}`)),
    remove: (line) => setText((current) => replaceLine(current, line.index, null)),
  };

  const addLines = (chosen: ParsedLine[]) => {
    let added = 0;
    let blocked = false;
    for (const line of chosen) {
      const result = cart.add(line.sku, line.quantity);
      if (result.ok) added += 1;
      else if (result.reason === 'source') blocked = true;
    }
    emit({ name: 'b2b.bulk_validated', plain: { en: 'The shop checked the pasted codes against live stock', pl: 'Sklep sprawdził wklejone kody ze stanem magazynu' }, source: 'shop', destination: 'odoo', path: ['shop', 'swarog', 'odoo'], payload: { lines: chosen.map((l) => ({ product_id: l.sku, quantity: l.quantity })) }, proposed: true });
    if (blocked) toast({ tone: 'warning', title: x.sourceConflict });
    if (added > 0) {
      toast({ tone: 'success', title: x.added(added), body: x.addedBody, actionLabel: x.goCart, onAction: () => navigate('/cart') });
      setText((current) => {
        const picked = new Set(chosen.map((l) => l.index));
        const done = new Set(lines.filter((l) => picked.has(l.index) || (l.check.kind === 'merged' && picked.has(l.check.into))).map((l) => l.index));
        return current
          .split(/\r?\n/)
          .filter((_, i) => !done.has(i))
          .join('\n');
      });
    }
  };

  return (
    <div className="grid gap-8 lg:grid-cols-5">
      <div className="flex flex-col gap-4 lg:col-span-2">
        <SkuPasteBox label={x.label} hint={x.hint} value={text} onChange={setText} marks={marks} placeholder={x.placeholder} />
        <div className="flex flex-wrap gap-2">
          <Button variant="secondary" size="sm" onClick={() => setText(samples.clean)}>
            {x.sampleClean}
          </Button>
          <Button variant="secondary" size="sm" onClick={() => setText(samples.errors)}>
            {x.sampleErrors}
          </Button>
          <Button variant="ghost" size="sm" disabled={text === ''} onClick={() => setText('')}>
            {x.clear}
          </Button>
        </div>
        {state === 'failed' ? (
          <Banner tone="danger" title={x.failed} action={retry}>
            {x.failedBody}
          </Banner>
        ) : null}
        <Panel title={x.summary}>
          <p aria-live="polite" className="flex flex-col type-small">
            {checking ? (
              <span className="text-muted">{x.checking}</span>
            ) : (
              <>
                <span className="text-success">{x.ready(ready.length)}</span>
                {problems.length > 0 ? <span className="text-warning">{x.problems(problems.length)}</span> : null}
              </>
            )}
          </p>
          {state === 'no-prices' ? (
            <Banner tone="warning" title={x.noPrices} action={retry}>
              {x.noPricesBody}
            </Banner>
          ) : null}
          {state === 'over-limit' ? (
            <Banner tone="warning" title={x.overLimit}>
              {x.overLimitBody(money(Math.floor(net / 2)), money(net))}
            </Banner>
          ) : null}
          <dl className="flex flex-col gap-2 border-t border-line pt-3 tabular-nums">
            <div className="flex justify-between gap-4">
              <dt className="text-muted">{x.totalNet}</dt>
              <dd className="font-semibold">{priced ? money(net) : '—'}</dd>
            </div>
            <div className="flex justify-between gap-4">
              <dt className="text-muted">{x.vat}</dt>
              <dd>{priced ? money(vatOf(net)) : '—'}</dd>
            </div>
            <div className="flex justify-between gap-4">
              <dt className="text-muted">{x.gross}</dt>
              <dd>{priced ? money(net + vatOf(net)) : '—'}</dd>
            </div>
          </dl>
          <p className="type-caption text-muted">{x.note}</p>
          <Button block disabled={ready.length === 0 || checking} onClick={() => addLines(ready)}>
            {ready.length > 0 ? x.addAll(ready.length) : x.nothingReady}
          </Button>
          <Link to="/cart" className="focus-ring min-h-11 self-start rounded-sm py-2 type-small font-semibold text-accent">
            {x.goCart}
          </Link>
        </Panel>
      </div>
      <div className="flex flex-col gap-6 lg:col-span-3">
        {own.length === 0 && partner.length === 0 ? (
          <Empty title={x.emptyTitle} body={x.emptyBody} />
        ) : (
          <HoodMarker on={hood} label="erp.stock">
            <BulkLines lines={own} actions={actions} caption={x.caption} checking={checking} priced={priced} />
          </HoodMarker>
        )}
        {partner.length > 0 ? (
          <section className="flex flex-col gap-3">
            <Banner
              tone="info"
              title={x.partnerTitle}
              action={
                <Button variant="secondary" size="sm" disabled={cartHasOwn || partnerReady.length === 0 || checking} onClick={() => addLines(partnerReady)}>
                  {x.partnerAdd}
                </Button>
              }
            >
              {x.partnerBody}
              {cartHasOwn ? ` ${x.partnerBlocked}` : ''}
            </Banner>
            <BulkLines lines={partner} actions={actions} caption={x.partnerTitle} checking={checking} priced={priced} />
          </section>
        ) : null}
      </div>
    </div>
  );
}

export function BulkOrder() {
  const x = useText(orderText).bulk;
  const state = useAsync(() => catalog.families(), []);
  const me = useSession((s) => s.customer?.id);
  const role = useB2b((s) => s.users.find((user) => user.id === me)?.role);
  if (role === 'accountant') return <Empty title={x.accountant} body={x.accountantBody} />;
  return (
    <div className="flex flex-col gap-8">
      <header className="flex max-w-3xl flex-col gap-2">
        <h1 className="type-display-xl">{x.title}</h1>
        <p className="type-body-lg text-muted">{x.lead}</p>
      </header>
      <StateView state={state} reload={state.reload} skeleton={<BulkSkeleton />}>
        {(families) => (families.length === 0 ? <Empty title={x.emptyTitle} body={x.emptyBody} /> : <Workbench families={families} />)}
      </StateView>
    </div>
  );
}
