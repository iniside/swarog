import { Button } from '@kovan/ds/components/Button';
import { Segmented } from '@kovan/ds/components/Choice';
import { OptionSwatch } from '@kovan/ds/components/Configure';
import type { SwatchTint } from '@kovan/ds/components/Configure';
import { Input } from '@kovan/ds/components/Field';
import type { Family } from '../../api/contract/catalog';
import { services } from '../../api/mock/seed/catalog';
import { useT, useText } from '../../i18n';
import { configureText } from '../../i18n/configure';
import { ENGRAVING_MAX } from './price';

export type EngravingFont = 'block' | 'serif' | 'mono';
export type EngravingPlace = 'body' | 'handle';

const tints: Record<string, SwatchTint> = { oak: 'oak', walnut: 'walnut', ash: 'ash', satin: 'satin', forge: 'forge' };

export function AxisGroups({ family, options, onChange }: { family: Family; options: Record<string, string>; onChange: (axisId: string, value: string) => void }) {
  const { t, pick, money, unit, net, b2b } = useT();
  return (
    <>
      {family.axes.map((axis) => (
        <OptionSwatch
          key={axis.id}
          legend={pick(axis.label)}
          value={options[axis.id] ?? ''}
          unavailableLabel={t.product.unavailable}
          onChange={(value) => onChange(axis.id, value)}
          options={axis.options.map((option) => {
            const match = family.variants.find((v) => family.axes.every((a) => v.options[a.id] === (a.id === axis.id ? option.value : options[a.id])));
            const delta = Math.abs(option.price_delta);
            const shown = b2b ? net(unit(delta), family.vat_rate) : unit(delta);
            return {
              value: option.value,
              label: pick(option.label),
              available: (match?.stock ?? 0) > 0,
              note: option.price_delta ? `${option.price_delta > 0 ? '+' : '−'}${money(shown)}` : undefined,
              tint: axis.id === 'size' ? 'none' : (tints[option.value] ?? 'none'),
            };
          })}
        />
      ))}
    </>
  );
}

export function EngravingPanel({
  text,
  font,
  place,
  onText,
  onFont,
  onPlace,
}: {
  text: string;
  font: EngravingFont;
  place: EngravingPlace;
  onText: (text: string) => void;
  onFont: (font: EngravingFont) => void;
  onPlace: (place: EngravingPlace) => void;
}) {
  const { money } = useT();
  const c = useText(configureText);
  return (
    <fieldset className="flex flex-col gap-4 rounded-skin border-skin border-line p-4">
      <legend className="type-title px-1">
        {c.engravingTitle} <span className="type-caption text-muted">+{money(services.engraving.price)}</span>
      </legend>
      <Input
        label={c.engravingLabel}
        hint={`${c.counter(text.length, ENGRAVING_MAX)}. ${c.engravingHint}`}
        maxLength={ENGRAVING_MAX}
        value={text}
        autoComplete="off"
        spellCheck={false}
        onChange={(event) => onText(event.target.value.slice(0, ENGRAVING_MAX))}
      />
      <div className="flex flex-wrap gap-4">
        <Segmented<EngravingFont>
          label={c.font}
          size="sm"
          value={font}
          onChange={onFont}
          options={[
            { value: 'block', label: c.fonts.block },
            { value: 'serif', label: c.fonts.serif },
            { value: 'mono', label: c.fonts.mono },
          ]}
        />
        <Segmented<EngravingPlace>
          label={c.place}
          size="sm"
          value={place}
          onChange={onPlace}
          options={[
            { value: 'body', label: c.places.body },
            { value: 'handle', label: c.places.handle },
          ]}
        />
      </div>
      {text ? (
        <Button variant="ghost" size="sm" className="self-start" onClick={() => onText('')}>
          {c.clearEngraving}
        </Button>
      ) : null}
    </fieldset>
  );
}
