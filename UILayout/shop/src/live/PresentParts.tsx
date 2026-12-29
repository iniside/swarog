/** An order that is a present, for the checkout and the order's page: the fields to say it with, and what was said. */
import { Checkbox } from '@kovan/ds/components/Choice';
import { Input, Textarea } from '@kovan/ds/components/Field';
import { useI18n, useText } from '../i18n/core';
import type { Errors } from './account/Form';
import { lettersLeft, NO_PRESENT, wishDays } from './presents';
import type { Present, PresentDraft } from './presents';
import { presentText } from './presentText';

export function PresentFields({ value = NO_PRESENT, errors, onChange }: { value?: PresentDraft; errors: Errors; onChange: (value: PresentDraft) => void }) {
  const x = useText(presentText);
  const { first, last } = wishDays();
  return (
    <fieldset className="flex flex-col gap-3">
      <legend className="mb-2 type-title">{x.title}</legend>
      <Checkbox label={x.itIs} hint={x.itIsHint} checked={value.on} onChange={(e) => onChange({ ...value, on: e.target.checked })} />
      {value.on && (
        <>
          <p className="type-small text-muted">{x.mails}</p>
          <Textarea id="present-message" rows={3} label={x.message} hint={x.left(lettersLeft(value))} value={value.message} error={errors['present-message']} onChange={(e) => onChange({ ...value, message: e.target.value })} />
          <Input id="present-day" type="date" min={first} max={last} label={x.day} hint={x.dayHint} value={value.day} error={errors['present-day']} onChange={(e) => onChange({ ...value, day: e.target.value })} />
          <Checkbox label={x.hidePrices} checked={value.hidePrices} onChange={(e) => onChange({ ...value, hidePrices: e.target.checked })} />
        </>
      )}
    </fieldset>
  );
}

export function PresentShown({ present }: { present: Present }) {
  const x = useText(presentText);
  const { locale } = useI18n();
  const day = Date.parse(present.wished_day ?? '');
  return (
    <>
      {present.message && <p className="whitespace-pre-line break-words">{present.message}</p>}
      {Number.isFinite(day) && <p>{x.wished(new Intl.DateTimeFormat(locale, { dateStyle: 'long', timeZone: 'UTC' }).format(day))}</p>}
      <p>{present.hide_prices ? x.pricesHidden : x.pricesShown}</p>
    </>
  );
}
