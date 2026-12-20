import { useState } from 'react';
import { Link } from 'react-router';
import { AddressForm, CheckoutSteps, ConfirmSeal, ReservationBar } from '@kovan/ds/components/Checkout';
import type { AddressField, AddressValue, CheckoutStep, SealState, StepState } from '@kovan/ds/components/Checkout';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import { useText } from '../../../i18n';
import { clock } from '../../../state/clock';
import { LibSection, Specimen, StateRow } from '../kit';
import { flowText } from '../text/flow';

const MINUTE = 60_000;
const HOLD = 35 * MINUTE;

const blank: AddressValue = { name: '', line1: '', line2: '', postcode: '', city: '', phone: '', company: '', vat_id: '' };

function Steps() {
  const t = useText(flowText).checkout.steps;
  const ids = ['cart', 'address', 'delivery', 'payment'] as const;
  const at = (current: number): CheckoutStep[] =>
    ids.map((id, index) => ({ id, label: t[id], state: (index < current ? 'done' : index === current ? 'current' : 'coming') as StepState }));
  return (
    <Specimen name="CheckoutSteps">
      <StateRow label={t.first} stack>
        <CheckoutSteps label={t.label} steps={at(0)} />
      </StateRow>
      <StateRow label={t.middle} stack>
        <CheckoutSteps label={t.label} steps={at(2)} />
      </StateRow>
      <StateRow label={t.last} stack>
        <CheckoutSteps label={t.label} steps={at(3)} />
      </StateRow>
    </Specimen>
  );
}

function Reservation() {
  const t = useText(flowText).checkout.reservation;
  const [times] = useState(() => {
    const now = clock.now();
    return {
      calm: { startedAt: now - 7 * MINUTE, endsAt: now - 7 * MINUTE + HOLD },
      warn: { startedAt: now - 31 * MINUTE, endsAt: now - 31 * MINUTE + HOLD },
      ended: { startedAt: now - 40 * MINUTE, endsAt: now - 40 * MINUTE + HOLD },
    };
  });
  const bar = (key: keyof typeof times) => (
    <ReservationBar startedAt={times[key].startedAt} endsAt={times[key].endsAt} now={clock.now} label={t.label} text={t.text} expiredLabel={t.expired} />
  );
  return (
    <Specimen name="ReservationBar" note={t.note}>
      <StateRow label={t.calm} stack>{bar('calm')}</StateRow>
      <StateRow label={t.warn} stack>{bar('warn')}</StateRow>
      <StateRow label={t.ended} stack>{bar('ended')}</StateRow>
    </Specimen>
  );
}

function Address() {
  const t = useText(flowText).checkout.address;
  const labels = { name: t.name, line1: t.line1, line2: t.line2, postcode: t.postcode, city: t.city, phone: t.phone, company: t.company, vat_id: t.vat_id, hints: t.hints };
  const [empty, setEmpty] = useState<AddressValue>(blank);
  const [broken, setBroken] = useState<AddressValue>({ ...blank, postcode: '3001', phone: '12 34' });
  const [company, setCompany] = useState<AddressValue>({
    name: 'Ewa Nowak', company: 'Bistro Żar sp. z o.o.', vat_id: '6762451890', line1: 'ul. Józefa 14', line2: '', postcode: '31-056', city: 'Kraków', phone: '601 234 567',
  });
  const update = (set: (fn: (v: AddressValue) => AddressValue) => void) => (field: AddressField, value: string) => set((v) => ({ ...v, [field]: value }));
  const brokenErrors: Partial<Record<AddressField, string>> = {
    name: broken.name ? undefined : t.errors.name,
    line1: broken.line1 ? undefined : t.errors.line1,
    postcode: /^\d{2}-\d{3}$/.test(broken.postcode) ? undefined : t.errors.postcode,
    city: broken.city ? undefined : t.errors.city,
    phone: broken.phone.replace(/\D/g, '').length >= 9 ? undefined : t.errors.phone,
  };
  return (
    <Specimen name="AddressForm">
      <StateRow label={t.empty} stack>
        <AddressForm idPrefix="lib-addr-empty" legend={t.legend} value={empty} errors={{}} onChange={update(setEmpty)} labels={labels} />
      </StateRow>
      <StateRow label={t.withErrors} stack>
        <AddressForm idPrefix="lib-addr-errors" legend={t.legend} value={broken} errors={brokenErrors} onChange={update(setBroken)} labels={labels} />
      </StateRow>
      <StateRow label={t.business} stack>
        <AddressForm idPrefix="lib-addr-company" legend={t.businessLegend} value={company} errors={{}} onChange={update(setCompany)} labels={labels} business />
      </StateRow>
    </Specimen>
  );
}

function Seal() {
  const t = useText(flowText).checkout.seal;
  const [round, setRound] = useState(0);
  const states: { state: SealState; label: string; caption: string }[] = [
    { state: 'waiting', label: t.waiting, caption: t.stateWaiting },
    { state: 'confirmed', label: t.confirmed, caption: t.stateConfirmed },
    { state: 'failed', label: t.failed, caption: t.stateFailed },
  ];
  return (
    <Specimen name="ConfirmSeal" note={t.note}>
      <div className="grid gap-6 md:grid-cols-3">
        {states.map((s) => (
          <StateRow key={`${s.state}-${round}`} label={s.caption}>
            <ConfirmSeal state={s.state} label={s.label} />
          </StateRow>
        ))}
      </div>
      <div>
        <Button variant="secondary" size="sm" onClick={() => setRound((n) => n + 1)}>
          {t.replay}
        </Button>
      </div>
    </Specimen>
  );
}

export function CheckoutSpecimens() {
  const t = useText(flowText).checkout;
  return (
    <LibSection id="checkout" title={t.title} lead={t.lead}>
      <Steps />
      <Reservation />
      <Address />
      <Seal />
      <Specimen name="ProviderFrame" note={t.provider.note}>
        <div>
          <Link to="/checkout/payment" className={buttonClass({ variant: 'secondary', size: 'md' })}>
            {t.provider.link}
          </Link>
        </div>
      </Specimen>
    </LibSection>
  );
}
