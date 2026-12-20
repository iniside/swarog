import { IssueFact, IssuePanel, OrderCard, TrackingPanel } from '@kovan/ds/components/Orders';
import { Button } from '@kovan/ds/components/Button';
import { StatusPill, Tag } from '@kovan/ds/components/Feedback';
import type { Tone } from '@kovan/ds/components/Feedback';
import { ImageSlot } from '@kovan/ds/components/Product';
import type { SilhouetteShape } from '@kovan/ds/components/Product';
import { Icon } from '@kovan/ds/icons';
import { cx } from '@kovan/ds/lib/cx';
import { useT, useText } from '../../../i18n';
import { LibSection, Specimen, StateRow } from '../kit';
import { flowText } from '../text/flow';

type State = 'pending' | 'paid' | 'fulfilled' | 'refunded' | 'chargeback' | 'cancelled';
type Ship = 'awaiting' | 'shipped' | 'delivered' | 'cancelled';
type Thumb = 'knife' | 'pan' | 'axe' | 'bottle';

const cards: { n: string; state: State; tone: Tone; ship?: Ship; shipTone?: Tone; total: number; items: Thumb[]; agent?: boolean }[] = [
  { n: 'KV-1001', state: 'pending', tone: 'warning', total: 64900, items: ['knife'] },
  { n: 'KV-1002', state: 'paid', tone: 'accent', ship: 'awaiting', shipTone: 'neutral', total: 89800, items: ['pan', 'bottle'], agent: true },
  { n: 'KV-1004', state: 'fulfilled', tone: 'success', ship: 'delivered', shipTone: 'success', total: 129700, items: ['knife', 'pan', 'bottle'] },
  { n: 'KV-1005', state: 'refunded', tone: 'info', total: 42900, items: ['axe'] },
  { n: 'KV-1006', state: 'chargeback', tone: 'danger', total: 74900, items: ['knife'] },
  { n: 'KV-1007', state: 'cancelled', tone: 'neutral', ship: 'cancelled', shipTone: 'neutral', total: 25900, items: ['pan'] },
];

function Thumbs({ items }: { items: Thumb[] }) {
  const t = useText(flowText).orders.thumb;
  return (
    <>
      {items.map((shape, index) => (
        <div key={`${shape}-${index}`} className="w-14">
          <ImageSlot shape={shape as SilhouetteShape} alt={t[shape]} />
        </div>
      ))}
    </>
  );
}

function Cards() {
  const t = useText(flowText).orders;
  const { money } = useT();
  return (
    <Specimen name="OrderCard">
      <div className="grid gap-5 lg:grid-cols-2">
        {cards.map((c, index) => (
          <StateRow key={c.n} label={t.states[c.state]} stack>
            <OrderCard
              title={t.order(c.n)}
              date={t.dates[index] ?? ''}
              pills={
                <>
                  <StatusPill tone={c.tone} label={t.states[c.state]} />
                  {c.ship ? <StatusPill tone={c.shipTone ?? 'neutral'} label={t.shipment[c.ship]} /> : null}
                </>
              }
              thumbnails={<Thumbs items={c.items} />}
              tag={c.agent ? <Tag>{t.agentTag}</Tag> : undefined}
              total={money(c.total)}
              actions={
                <>
                  <Button variant="secondary" size="sm">{t.view}</Button>
                  {c.state === 'pending' ? <Button size="sm">{t.pay}</Button> : null}
                  {c.state === 'fulfilled' ? <Button variant="ghost" size="sm">{t.returnItems}</Button> : null}
                  {c.state === 'cancelled' ? <Button variant="ghost" size="sm">{t.reorder}</Button> : null}
                </>
              }
            />
          </StateRow>
        ))}
      </div>
    </Specimen>
  );
}

function Issues() {
  const t = useText(flowText).orders.issues;
  const { money } = useT();
  return (
    <Specimen name="IssuePanel" note="IssuePanel · IssueFact">
      <StateRow label={t.toneLabel('warning')} stack>
        <IssuePanel
          tone="warning"
          title={t.stock.title}
          facts={
            <>
              <IssueFact label={t.stock.item} value={t.stock.itemValue} />
              <IssueFact label={t.stock.back} value={t.stock.backValue} />
              <IssueFact label={t.stock.refund} value={money(54900)} tone="warning" />
            </>
          }
          actions={
            <>
              <Button size="sm">{t.stock.wait}</Button>
              <Button variant="secondary" size="sm">{t.stock.refundAction}</Button>
            </>
          }
        >
          {t.stock.body}
        </IssuePanel>
      </StateRow>
      <StateRow label={t.toneLabel('success')} stack>
        <IssuePanel
          tone="success"
          title={t.revived.title}
          facts={
            <>
              <IssueFact label={t.revived.received} value={money(89800)} tone="success" />
              <IssueFact label={t.revived.when} value={t.revived.whenValue} />
              <IssueFact label={t.revived.reopened} value={t.revived.reopenedValue} />
            </>
          }
          actions={
            <>
              <Button size="sm">{t.revived.ok}</Button>
              <Button variant="ghost" size="sm">{t.revived.cancel}</Button>
            </>
          }
        >
          {t.revived.body}
        </IssuePanel>
      </StateRow>
      <StateRow label={t.toneLabel('info')} stack>
        <IssuePanel
          tone="info"
          title={t.refund.title}
          facts={
            <>
              <IssueFact label={t.refund.amount} value={money(42900)} tone="info" />
              <IssueFact label={t.refund.started} value={t.refund.startedValue} />
              <IssueFact label={t.refund.expected} value={t.refund.expectedValue} />
            </>
          }
          actions={<Button variant="secondary" size="sm">{t.refund.help}</Button>}
        >
          {t.refund.body}
        </IssuePanel>
      </StateRow>
      <StateRow label={t.toneLabel('danger')} stack>
        <IssuePanel
          tone="danger"
          title={t.mismatch.title}
          facts={
            <>
              <IssueFact label={t.mismatch.expectedLabel} value={money(74900)} />
              <IssueFact label={t.mismatch.paidLabel} value={money(70000)} />
              <IssueFact label={t.mismatch.diffLabel} value={money(4900)} tone="danger" />
            </>
          }
          actions={
            <>
              <Button size="sm">{t.mismatch.payDiff}</Button>
              <Button variant="secondary" size="sm">{t.mismatch.returnMoney}</Button>
            </>
          }
        >
          {t.mismatch.body}
        </IssuePanel>
      </StateRow>
    </Specimen>
  );
}

function Steps({ reached }: { reached: number }) {
  const t = useText(flowText).orders.tracking;
  return (
    <ol className="grid gap-3">
      {t.steps.map((step, index) => (
        <li key={step} className={cx('type-body flex items-center gap-3', index <= reached ? 'text-text' : 'text-muted')}>
          <span aria-hidden="true" className={cx('flex size-6 items-center justify-center rounded-pill border-hairline', index <= reached ? 'border-accent bg-accent text-on-accent' : 'border-line')}>
            {index <= reached ? <Icon name="check" size="sm" /> : null}
          </span>
          {step}
        </li>
      ))}
    </ol>
  );
}

function Tracking() {
  const all = useText(flowText).orders;
  const t = all.tracking;
  const number = '6230 4419 0087';
  return (
    <Specimen name="TrackingPanel">
      <StateRow label={t.with} stack>
        <TrackingPanel
          title={t.title}
          status={<StatusPill tone="accent" label={all.shipment.shipped} live />}
          tracking={
            <>
              <span className="type-small text-muted">{t.number}</span>
              <span className="type-mono text-text">{number}</span>
              <Button variant="ghost" size="sm" onClick={() => void navigator.clipboard?.writeText(number)}>
                {t.copy}
              </Button>
            </>
          }
        >
          <p className="type-body mb-4 text-muted">{t.body}</p>
          <Steps reached={2} />
        </TrackingPanel>
      </StateRow>
      <StateRow label={t.without} stack>
        <TrackingPanel title={t.title} status={<StatusPill tone="neutral" label={all.shipment.awaiting} />}>
          <p className="type-body mb-4 text-muted">{t.waiting}</p>
          <Steps reached={0} />
        </TrackingPanel>
      </StateRow>
    </Specimen>
  );
}

export function OrderSpecimens() {
  const t = useText(flowText).orders;
  return (
    <LibSection id="orders" title={t.title} lead={t.lead}>
      <Cards />
      <Issues />
      <Tracking />
    </LibSection>
  );
}
