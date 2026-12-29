import { Checkbox } from '@kovan/ds/components/Choice';
import { Input } from '@kovan/ds/components/Field';
import { useI18n, useText } from '../i18n/core';
import type { LiveExtra } from './catalog';
import { extrasText } from './extrasText';
import { localized } from './family';

/** The chosen extras by key, each with what the customer wrote for it. */
export type ChosenExtras = Readonly<Record<string, string>>;

const lengthOf = (text: string) => [...text].length;
export const isMissing = (extra: LiveExtra, chosen: ChosenExtras) => extra.textMax !== undefined && chosen[extra.key]?.trim() === '';
export const textFieldId = (key: string) => `extra-text-${key}`;

/** What can be added to every piece, with its price and, for an extra with a text, the field for it. */
export function ExtrasPicker({ offered, chosen, onChange, tried }: { offered: LiveExtra[]; chosen: ChosenExtras; onChange: (chosen: ChosenExtras) => void; tried: boolean }) {
  const { lang, moneyIn } = useI18n();
  const x = useText(extrasText);
  const toggle = (key: string, on: boolean) => {
    const { [key]: _, ...others } = chosen;
    onChange(on ? { ...others, [key]: '' } : others);
  };
  return (
    <fieldset className="flex flex-col gap-3 rounded-skin border-skin border-line p-4">
      <legend className="type-title px-1">{x.title}</legend>
      {offered.map((extra) => {
        const { key, textMax } = extra;
        const name = localized(extra.names, lang, key);
        const written = chosen[key];
        const hint = [localized(extra.description, lang), extra.noReturn && x.noReturn].filter(Boolean).join(' ');
        return (
          <div key={key} className="flex flex-col gap-2">
            <Checkbox label={extra.price === 0 ? x.free(name) : x.each(name, moneyIn(extra.price, extra.currency))} hint={hint || undefined} checked={written !== undefined} onChange={(event) => toggle(key, event.target.checked)} />
            {written !== undefined && textMax !== undefined && (
              <Input
                id={textFieldId(key)}
                label={x.textFor(name)}
                hint={`${x.left(textMax - lengthOf(written))} ${x.signs}`}
                error={tried && isMissing(extra, chosen) ? x.missing : undefined}
                autoComplete="off"
                spellCheck={false}
                value={written}
                // The server counts characters, of which `maxLength` counts some twice.
                onChange={(event) => onChange({ ...chosen, [key]: [...event.target.value.normalize('NFC')].slice(0, textMax).join('') })}
              />
            )}
          </div>
        );
      })}
    </fieldset>
  );
}
