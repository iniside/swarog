import { useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { QuantityControl } from '@kovan/ds/components/Choice';
import { Input } from '@kovan/ds/components/Field';
import { Banner } from '@kovan/ds/components/Feedback';
import { CartLine, MapFrame, OrderSummary, PaymentMethodPicker } from '@kovan/ds/components/Commerce';
import { Icon } from '@kovan/ds/icons';
import { useT, useText } from '../../../i18n';
import { LibSection, Specimen, StateRow } from '../kit';
import { commerceText } from '../text/commerce';
import { fam, priceOf } from './data';

const PIN_SPOTS = [
  { x: 22, y: 18 },
  { x: 55, y: 34 },
  { x: 80, y: 12 },
];

export function CartLib() {
  const text = useText(commerceText).cart;
  const { pick, money } = useT();
  const [qty, setQty] = useState(1);
  const [maxQty, setMaxQty] = useState(3);
  const [pay, setPay] = useState('blik');
  const [pin, setPin] = useState('pin-1');
  const [routePin, setRoutePin] = useState('pin-0');

  const chef = fam('chef-210');
  const pan = fam('pan-carbon');
  const axe = fam('axe-splitting');
  const oil = fam('care-oil');
  const subtotal = priceOf(chef.id) + priceOf(oil.id);
  const pins = text.pins.map((label, index) => ({ id: `pin-${index}`, label, ...PIN_SPOTS[index]! }));
  const pinLabel = (id: string) => pins.find((p) => p.id === id)?.label ?? '';

  const quantity = (name: string, value: number, max: number, onChange: (n: number) => void) => (
    <QuantityControl label={text.qtyLabel(name)} value={value} max={max} onChange={onChange} refusal={text.refusal} decreaseLabel={text.decrease} increaseLabel={text.increase} />
  );
  const actions = (
    <>
      <Button variant="ghost" size="sm">
        {text.later}
      </Button>
      <Button variant="ghost" size="sm" iconStart={<Icon name="close" size="sm" />}>
        {text.remove}
      </Button>
    </>
  );

  return (
    <LibSection id="cart-checkout" title={text.title} lead={text.lead}>
      <Specimen name="CartLine">
        <StateRow label={text.lineStates.normal} stack>
          <ul>
            <CartLine name={pick(chef.name)} detail={pick(chef.tagline)} shape={chef.shape} price={money(priceOf(chef.id) * qty)} quantity={quantity(pick(chef.name), qty, 9, setQty)} actions={actions} />
          </ul>
        </StateRow>
        <StateRow label={text.lineStates.low} stack>
          <ul>
            <CartLine
              name={pick(pan.name)}
              shape={pan.shape}
              price={money(priceOf(pan.id))}
              quantity={quantity(pick(pan.name), 1, 3, () => undefined)}
              note={<p className="type-small text-warning">{text.lowNote}</p>}
              actions={actions}
            />
          </ul>
        </StateRow>
        <StateRow label={text.lineStates.max} stack>
          <ul>
            <CartLine name={pick(oil.name)} shape={oil.shape} price={money(priceOf(oil.id) * maxQty)} quantity={quantity(pick(oil.name), maxQty, 3, setMaxQty)} actions={actions} />
          </ul>
        </StateRow>
        <StateRow label={text.lineStates.gone} stack>
          <ul>
            <CartLine
              name={pick(axe.name)}
              shape={axe.shape}
              price={money(priceOf(axe.id))}
              quantity={<span className="type-small text-muted">1</span>}
              note={<p className="type-small text-danger">{text.goneNote}</p>}
              actions={
                <Button variant="danger" size="sm">
                  {text.remove}
                </Button>
              }
            />
          </ul>
        </StateRow>
      </Specimen>

      <Specimen name="OrderSummary" className="lg:grid-cols-3">
        <StateRow label={text.summaryStates.plain} stack>
          <OrderSummary
            title={text.summaryTitle}
            rows={[
              { label: text.subtotal, value: money(subtotal) },
              { label: text.shipping, value: money(1499) },
            ]}
            totalLabel={text.total}
            total={money(subtotal + 1499)}
            totalNote={text.totalNote}
            footer={<Button block>{text.checkout}</Button>}
          />
        </StateRow>
        <StateRow label={text.summaryStates.discount} stack>
          <OrderSummary
            title={text.summaryTitle}
            rows={[
              { label: text.subtotal, value: money(subtotal) },
              { label: text.discount, value: `− ${money(Math.round(subtotal / 10))}`, tone: 'discount' },
              { label: text.shipping, value: text.free, tone: 'muted' },
            ]}
            totalLabel={text.total}
            total={money(subtotal - Math.round(subtotal / 10))}
            totalNote={text.totalNote}
          />
        </StateRow>
        <StateRow label={text.summaryStates.gift} stack>
          <OrderSummary title={text.summaryTitle} rows={[]} totalLabel={text.total} total={money(subtotal)} gift giftNote={text.giftNote} />
        </StateRow>
      </Specimen>

      <Specimen name="Input (code field)">
        <StateRow label={text.codeStates.empty}>
          <div className="flex flex-wrap items-end gap-2">
            <Input label={text.codeLabel} autoComplete="off" />
            <Button variant="secondary">{text.codeApply}</Button>
          </div>
        </StateRow>
        <StateRow label={text.codeStates.ok} stack>
          <div className="flex flex-wrap items-end gap-2">
            <Input label={text.codeLabel} defaultValue="FORGE10" hint={text.codeOk} />
            <Button variant="secondary">{text.codeApply}</Button>
          </div>
          <Banner tone="success" title={text.codeOk} />
        </StateRow>
        <StateRow label={text.codeStates.bad}>
          <div className="flex flex-wrap items-end gap-2">
            <Input label={text.codeLabel} defaultValue="AUTUMN25" error={text.codeBad} />
            <Button variant="secondary">{text.codeApply}</Button>
          </div>
        </StateRow>
      </Specimen>

      <Specimen name="PaymentMethodPicker">
        <StateRow label={text.payState} stack>
          <div className="max-w-md">
            <PaymentMethodPicker
              label={text.payLabel}
              value={pay}
              onChange={setPay}
              options={[
                { value: 'blik', label: text.pay.blik, hint: text.pay.blikHint, icon: <Icon name="phone" size="md" /> },
                { value: 'card', label: text.pay.card, hint: text.pay.cardHint, icon: <Icon name="card" size="md" /> },
              ]}
            />
          </div>
        </StateRow>
      </Specimen>

      <Specimen name="MapFrame" className="lg:grid-cols-2">
        <StateRow label={text.mapStates.pins} stack>
          <MapFrame label={text.mapLabel} pins={pins} selected={pin} onSelect={setPin} />
          <p aria-live="polite" className="type-small text-muted">
            {text.selectedPin(pinLabel(pin))}
          </p>
        </StateRow>
        <StateRow label={text.mapStates.route} stack>
          <MapFrame label={text.mapLabel} pins={pins} selected={routePin} onSelect={setRoutePin} route={[{ x: 6, y: 50 }, { x: 30, y: 40 }, PIN_SPOTS[0]!]} />
          <p aria-live="polite" className="type-small text-muted">
            {text.selectedPin(pinLabel(routePin))}
          </p>
        </StateRow>
      </Specimen>
    </LibSection>
  );
}
