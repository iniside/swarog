import { useEffect, useState } from 'react';
import type { MouseEvent } from 'react';
import { Link, useNavigate } from 'react-router';
import { Button, buttonClass } from '@kovan/ds/components/Button';
import type { ButtonSize, ButtonVariant } from '@kovan/ds/components/Button';
import { Input, SearchField, Select, Textarea } from '@kovan/ds/components/Field';
import { ButtonLink, Slider, Stepper, TextLink } from '@kovan/ds/components/Inputs';
import { Icon } from '@kovan/ds/icons';
import { useT, useText } from '../../../i18n';
import { LibSection, Specimen, StateRow } from '../kit';
import { controlsText } from '../text/controls';

const VARIANTS: ButtonVariant[] = ['primary', 'secondary', 'ghost', 'danger'];
const SIZES: ButtonSize[] = ['sm', 'md', 'lg'];

export function ButtonsSection() {
  const x = useText(controlsText);
  const b = x.b;
  const navigate = useNavigate();
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (!busy) return;
    const timer = window.setTimeout(() => setBusy(false), 1800);
    return () => window.clearTimeout(timer);
  }, [busy]);

  const go = (to: string) => (event: MouseEvent<HTMLAnchorElement>) => {
    event.preventDefault();
    navigate(to);
  };
  const stay = (event: MouseEvent<HTMLAnchorElement>) => event.preventDefault();

  return (
    <LibSection id="buttons" title={b.title} lead={b.lead}>
      <Specimen name="Button">
        {VARIANTS.map((variant) => (
          <StateRow key={variant} label={`${b.variant[variant]}: ${SIZES.map((s) => b.size[s]).join(', ')}`}>
            {SIZES.map((size) => (
              <Button key={size} variant={variant} size={size}>
                {b.label[variant]}
              </Button>
            ))}
          </StateRow>
        ))}
        <StateRow label={b.withIcon}>
          <Button iconStart={<Icon name="cart" size="sm" aria-hidden="true" />}>{b.label.primary}</Button>
          <Button variant="secondary" iconStart={<Icon name="heart" size="sm" aria-hidden="true" />}>
            {b.label.secondary}
          </Button>
          <Button variant="ghost" iconEnd={<Icon name="arrowRight" size="sm" aria-hidden="true" />}>
            {b.goCheckout}
          </Button>
        </StateRow>
        <StateRow label={b.block} stack>
          <Button block size="lg">
            {b.blockLabel}
          </Button>
        </StateRow>
        <StateRow label={x.common.disabled}>
          {VARIANTS.map((variant) => (
            <Button key={variant} variant={variant} disabled>
              {b.label[variant]}
            </Button>
          ))}
        </StateRow>
        <StateRow label={b.loading}>
          <Button loading>{b.loadingLabel}</Button>
          <Button variant="secondary" loading>
            {b.loadingLabel}
          </Button>
          <Button variant="secondary" loading={busy} onClick={() => setBusy(true)} aria-live="polite">
            {busy ? b.loadingLabel : b.busyTry}
          </Button>
        </StateRow>
        <StateRow label={b.forced}>
          {(['hover', 'focus', 'active'] as const).map((state) => (
            <Button key={state} forceState={state}>
              {b.forcedLabel[state]}
            </Button>
          ))}
          {(['hover', 'active'] as const).map((state) => (
            <Button key={state} variant="secondary" forceState={state}>
              {b.forcedLabel[state]}
            </Button>
          ))}
        </StateRow>
      </Specimen>
      <Specimen name="buttonClass" note={b.buttonClassNote}>
        <StateRow label={x.common.variants}>
          <Link to="/products?category=knives" className={buttonClass({ variant: 'primary', size: 'lg' })}>
            {b.buttonClassLink}
          </Link>
          <Link to="/products?category=knives" className={buttonClass({ variant: 'secondary' })}>
            {b.buttonClassLink}
          </Link>
        </StateRow>
      </Specimen>
      <Specimen name="ButtonLink" note={b.buttonLinkNote}>
        <StateRow label={x.common.variants}>
          <ButtonLink render={(className) => <Link to="/cart" className={className}>{b.buttonLinkLabel}</Link>} />
          <ButtonLink variant="ghost" size="sm" render={(className) => <Link to="/about" className={className}>{b.buttonLinkSecondary}</Link>} />
        </StateRow>
      </Specimen>
      <Specimen name="TextLink" note={b.textLinkNote}>
        <StateRow label={b.inline}>
          <p className="type-body max-w-2xl text-text">
            {b.inlineBefore}
            <TextLink href="/care" onClick={go('/care')}>
              {b.inlineLink}
            </TextLink>
            {b.inlineAfter}
          </p>
        </StateRow>
        <StateRow label={b.standalone}>
          <TextLink variant="standalone" href="/care" onClick={go('/care')}>
            {b.standaloneLink}
          </TextLink>
        </StateRow>
        <StateRow label={b.external}>
          <TextLink variant="external" href="https://www.odoo.com" externalLabel={b.externalLabel} onClick={stay}>
            {b.externalLink}
          </TextLink>
        </StateRow>
      </Specimen>
    </LibSection>
  );
}

export function FieldsSection() {
  const x = useText(controlsText);
  const f = x.f;
  const { money } = useT();
  const [form, setForm] = useState({ empty: '', filled: 'ANNA', hint: '', email: 'anna.kovan.pl', phone: '', post: '', password: '', note: '', noteLong: '' });
  const set = (key: keyof typeof form) => (event: { currentTarget: { value: string } }) => {
    const value = event.currentTarget.value;
    setForm((current) => ({ ...current, [key]: value }));
  };
  const [steel, setSteel] = useState('carbon');
  const [product, setProduct] = useState('chef');
  const [query, setQuery] = useState('santoku');
  const [intent, setIntent] = useState('');
  const [blade, setBlade] = useState(210);
  const [budget, setBudget] = useState(40000);

  const steelOptions = [
    { value: 'carbon', label: f.steelOptions.carbon },
    { value: 'damascus', label: f.steelOptions.damascus },
    { value: 'stainless', label: f.steelOptions.stainless, disabled: true },
  ];

  return (
    <LibSection id="fields" title={f.title} lead={f.lead}>
      <Specimen name="Input" className="md:grid-cols-2">
        <StateRow label={f.default} stack>
          <Input label={f.nameLabel} placeholder={f.namePlaceholder} value={form.empty} onChange={set('empty')} maxLength={12} />
        </StateRow>
        <StateRow label={f.filled} stack>
          <Input label={f.nameLabel} value={form.filled} onChange={set('filled')} maxLength={12} />
        </StateRow>
        <StateRow label={f.withHint} stack>
          <Input label={f.postcodeLabel} hint={f.postcodeHint} inputMode="numeric" autoComplete="postal-code" value={form.post} onChange={set('post')} />
        </StateRow>
        <StateRow label={f.withError} stack>
          <Input label={f.emailLabel} type="email" autoComplete="email" error={form.email.includes('@') ? undefined : f.emailError} value={form.email} onChange={set('email')} />
        </StateRow>
        <StateRow label={x.common.disabled} stack>
          <Input label={f.nameLabel} value="KOVAN" disabled readOnly />
        </StateRow>
        <StateRow label={f.required} stack>
          <Input label={`${f.phoneLabel} *`} type="tel" autoComplete="tel" required value={form.phone} onChange={set('phone')} />
        </StateRow>
      </Specimen>
      <Specimen name="Input type=password" note={f.passwordNote}>
        <StateRow label={f.password} stack>
          <Input label={f.passwordLabel} type="password" autoComplete="new-password" hint={f.passwordHint} value={form.password} onChange={set('password')} />
        </StateRow>
      </Specimen>
      <Specimen name="Textarea" className="md:grid-cols-2">
        <StateRow label={f.withHint} stack>
          <Textarea label={f.noteLabel} placeholder={f.notePlaceholder} hint={f.noteHint} value={form.note} onChange={set('note')} />
        </StateRow>
        <StateRow label={f.withError} stack>
          <Textarea label={f.noteLabel} error={f.noteError} value={form.noteLong || f.noteHint.repeat(6)} onChange={set('noteLong')} />
        </StateRow>
        <StateRow label={x.common.disabled} stack>
          <Textarea label={f.noteLabel} rows={2} disabled value={f.notePlaceholder} readOnly />
        </StateRow>
      </Specimen>
      <Specimen name="Select" className="md:grid-cols-2">
        <StateRow label={f.default} stack>
          <Select label={f.steelLabel} options={steelOptions} value={steel} onChange={(event) => setSteel(event.currentTarget.value)} />
        </StateRow>
        <StateRow label={f.groupsLabel} stack>
          <Select label={f.groupsLabel} value={product} onChange={(event) => setProduct(event.currentTarget.value)}>
            <optgroup label={f.groupKnives}>
              <option value="chef">{f.chef}</option>
              <option value="santoku">{f.santoku}</option>
            </optgroup>
            <optgroup label={f.groupPans}>
              <option value="pan">{f.panCarbon}</option>
              <option value="crepe">{f.crepe}</option>
            </optgroup>
          </Select>
        </StateRow>
        <StateRow label={f.withError} stack>
          <Select label={f.steelLabel} error={f.steelError} options={[{ value: '', label: '—' }, ...steelOptions]} defaultValue="" />
        </StateRow>
        <StateRow label={x.common.disabled} stack>
          <Select label={f.steelLabel} options={steelOptions} disabled defaultValue="carbon" />
        </StateRow>
      </Specimen>
      <Specimen name="SearchField" className="md:grid-cols-2">
        <StateRow label={f.default} stack>
          <SearchField label={f.searchLabel} placeholder={f.searchPlaceholder} value={query} onChange={(event) => setQuery(event.currentTarget.value)} />
        </StateRow>
        <StateRow label={f.intent} stack>
          <SearchField label={f.searchLabel} intent placeholder={f.intentPlaceholder} value={intent} onChange={(event) => setIntent(event.currentTarget.value)} />
        </StateRow>
        <StateRow label={f.trailing} stack>
          <SearchField
            label={f.searchLabel}
            value={query}
            onChange={(event) => setQuery(event.currentTarget.value)}
            trailing={
              query ? (
                <button type="button" onClick={() => setQuery('')} aria-label={f.clear} className="focus-ring flex min-h-11 min-w-11 items-center justify-center rounded-skin text-muted hover:text-text">
                  <Icon name="close" size="sm" aria-hidden="true" />
                </button>
              ) : null
            }
          />
        </StateRow>
        <StateRow label={x.common.disabled} stack>
          <SearchField label={f.searchLabel} placeholder={f.searchPlaceholder} disabled />
        </StateRow>
      </Specimen>
      <Specimen name="Stepper" note={f.stepperNote} className="md:grid-cols-2">
        <StateRow label={f.default} stack>
          <Stepper label={f.bladeLabel} value={blade} min={150} max={270} step={15} unit="mm" onChange={setBlade} decreaseLabel={f.lessLabel} increaseLabel={f.moreLabel} />
        </StateRow>
        <StateRow label={f.atMin} stack>
          <Stepper label={f.bladeLabel} value={150} min={150} max={270} step={15} unit="mm" onChange={() => undefined} decreaseLabel={f.lessLabel} increaseLabel={f.moreLabel} />
        </StateRow>
        <StateRow label={f.withError} stack>
          <Stepper label={f.bladeLabel} value={150} min={150} max={270} step={15} unit="mm" error={f.bladeError} onChange={() => undefined} decreaseLabel={f.lessLabel} increaseLabel={f.moreLabel} />
        </StateRow>
        <StateRow label={x.common.disabled} stack>
          <Stepper label={f.bladeLabel} value={210} min={150} max={270} step={15} unit="mm" disabled onChange={() => undefined} decreaseLabel={f.lessLabel} increaseLabel={f.moreLabel} />
        </StateRow>
      </Specimen>
      <Specimen name="Slider" className="md:grid-cols-2">
        <StateRow label={f.withHint} stack>
          <Slider label={f.budgetLabel} hint={f.budgetHint} value={budget} min={5000} max={120000} step={500} format={money} onChange={setBudget} />
        </StateRow>
        <StateRow label={x.common.disabled} stack>
          <Slider label={f.budgetLabel} value={40000} min={5000} max={120000} step={500} format={money} disabled onChange={() => undefined} />
        </StateRow>
      </Specimen>
    </LibSection>
  );
}
