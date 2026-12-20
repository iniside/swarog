import { useState, type ReactNode } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Badge } from '@kovan/ds/components/Feedback';
import { HoodMarker } from '@kovan/ds/components/Platform';
import { Logo, LogoMark, Wordmark } from '@kovan/ds/components/Brand';
import { Illustration, type IllustrationScene } from '@kovan/ds/components/Illustration';
import { Icon, icons, type IconName } from '@kovan/ds/icons';
import { cx } from '@kovan/ds/lib/cx';
import tokens from '../../../../shop-design-system/tokens.json';
import type { Skin } from '../../state/settings';
import { useText } from '../../i18n';
import { LibSection, SkinFrame, Specimen, StateRow } from './kit';
import { foundationsText } from './text/foundations';

export const foundationsNav: { id: string; en: string; pl: string }[] = [
  { id: 'colour', en: foundationsText.en.nav.colour, pl: foundationsText.pl.nav.colour },
  { id: 'type', en: foundationsText.en.nav.type, pl: foundationsText.pl.nav.type },
  { id: 'space-shape', en: foundationsText.en.nav.spaceShape, pl: foundationsText.pl.nav.spaceShape },
  { id: 'motion', en: foundationsText.en.nav.motion, pl: foundationsText.pl.nav.motion },
  { id: 'icons-brand', en: foundationsText.en.nav.iconsBrand, pl: foundationsText.pl.nav.iconsBrand },
  { id: 'skins', en: foundationsText.en.nav.skins, pl: foundationsText.pl.nav.skins },
];

const SWATCHES: [string, string][] = [
  ['ground', 'bg-ground'], ['surface', 'bg-surface'], ['raised', 'bg-raised'], ['line', 'bg-line'],
  ['text', 'bg-text'], ['muted', 'bg-muted'], ['accent', 'bg-accent'], ['on-accent', 'bg-on-accent'],
  ['success', 'bg-success'], ['warning', 'bg-warning'], ['danger', 'bg-danger'], ['info', 'bg-info'],
];

const PAIRS: { fg: string; bg: string; cls: string }[] = [
  { fg: 'text', bg: 'ground', cls: 'bg-ground text-text' },
  { fg: 'text', bg: 'surface', cls: 'bg-surface text-text' },
  { fg: 'text', bg: 'raised', cls: 'bg-raised text-text' },
  { fg: 'muted', bg: 'ground', cls: 'bg-ground text-muted' },
  { fg: 'muted', bg: 'surface', cls: 'bg-surface text-muted' },
  { fg: 'muted', bg: 'raised', cls: 'bg-raised text-muted' },
  { fg: 'on-accent', bg: 'accent', cls: 'bg-accent text-on-accent' },
  { fg: 'success', bg: 'surface', cls: 'bg-surface text-success' },
  { fg: 'warning', bg: 'surface', cls: 'bg-surface text-warning' },
  { fg: 'danger', bg: 'surface', cls: 'bg-surface text-danger' },
  { fg: 'info', bg: 'surface', cls: 'bg-surface text-info' },
];

const TYPE_SCALE: [string, string][] = [
  ['type-display-2xl', 'type-display-2xl'], ['type-display-xl', 'type-display-xl'], ['type-display-lg', 'type-display-lg'],
  ['type-heading', 'type-heading'], ['type-title', 'type-title'], ['type-body-lg', 'type-body-lg'], ['type-body', 'type-body'],
  ['type-small', 'type-small'], ['type-caption', 'type-caption'], ['type-mono', 'type-mono'],
];

const SPACING: [string, string][] = [
  ['1', 'w-1'], ['2', 'w-2'], ['3', 'w-3'], ['4', 'w-4'], ['6', 'w-6'],
  ['8', 'w-8'], ['12', 'w-12'], ['16', 'w-16'], ['24', 'w-24'], ['32', 'w-32'],
];

const RADII = ['rounded-none', 'rounded-sm', 'rounded-md', 'rounded-lg', 'rounded-skin', 'rounded-pill'];
const BORDERS = ['border-hairline', 'border-skin', 'border-strong'];
const SHADOWS = ['shadow-1', 'shadow-2', 'shadow-3', 'shadow-glow'];
const LAYERS = ['sticky', 'header', 'demobar', 'drawer', 'modal', 'toast', 'tooltip'];
const LAYER_INDENT = ['ml-0', 'ml-4', 'ml-8', 'ml-12', 'ml-16', 'ml-24', 'ml-32'];

const MOTIONS: { id: string; util: string; off: string; on: string }[] = [
  { id: 'strike', util: 'transition motion-strike', off: 'translate-x-0 bg-accent', on: 'translate-x-24 bg-accent' },
  { id: 'drop', util: 'transition motion-drop', off: 'translate-x-0 bg-accent', on: 'translate-x-24 bg-accent' },
  { id: 'heat', util: 'transition motion-heat', off: 'bg-raised shadow-1', on: 'bg-accent shadow-glow' },
  { id: 'cool', util: 'transition motion-cool', off: 'bg-accent shadow-glow', on: 'bg-raised shadow-1' },
];

const SCENES: IllustrationScene[] = ['empty-cart', 'no-results', 'no-orders', 'error', 'offline', 'empty-list'];
const ICON_NAMES = Object.keys(icons) as IconName[];
const SKINS: Skin[] = ['forge', 'paper', 'pop'];

const tokenValue = (list: { name: string; value: unknown }[], name: string) => {
  const found = list.find((token) => token.name === name);
  return typeof found?.value === 'string' ? found.value : '';
};

function motionSpec(id: string) {
  const ref = tokenValue(tokens.transition.tokens, `ds-transition-${id}`);
  const [durationRef = '', easingRef = ''] = Array.from(ref.matchAll(/\{([^}]+)\}/g), (match) => match[1]);
  return { duration: tokenValue(tokens.duration.tokens, durationRef), easing: tokenValue(tokens.easing.tokens, easingRef) };
}

function Row({ name, value, note, children }: { name: string; value?: string; note?: string; children: ReactNode }) {
  return (
    <li className="grid items-center gap-3 border-b-hairline border-line py-3 md:grid-cols-12">
      <div className="md:col-span-4">
        <p className="type-mono text-text">{name}</p>
        {value ? <p className="type-caption font-mono text-muted">{value}</p> : null}
        {note ? <p className="type-small text-muted">{note}</p> : null}
      </div>
      <div className="min-w-0 md:col-span-8">{children}</div>
    </li>
  );
}

function ColourSection() {
  const x = useText(foundationsText).colour;
  return (
    <LibSection id="colour" title={x.title} lead={x.lead}>
      <Specimen name={x.swatches} className="sm:grid-cols-2 xl:grid-cols-3">
        {SWATCHES.map(([name, cls]) => (
          <div key={name} className="flex items-start gap-3">
            <span aria-hidden="true" className={cx('size-14 shrink-0 rounded-skin border-hairline border-line', cls)} />
            <div>
              <p className="type-mono text-text">{name}</p>
              <p className="type-small text-muted">{x.roles[name]}</p>
            </div>
          </div>
        ))}
      </Specimen>
      <Specimen name={x.pairs} note={x.pairsNote} className="sm:grid-cols-2 xl:grid-cols-3">
        {PAIRS.map((pair) => (
          <div key={pair.fg + pair.bg} className={cx('rounded-skin border-hairline border-line p-4', pair.cls)}>
            <p className="type-title">{x.sample}</p>
            <p className="type-caption font-mono">{x.on(pair.fg, pair.bg)}</p>
          </div>
        ))}
      </Specimen>
    </LibSection>
  );
}

function TypeSection() {
  const x = useText(foundationsText).type;
  return (
    <LibSection id="type" title={x.title} lead={x.lead}>
      <Specimen name={x.scale} note={x.fluid}>
        <ul>
          {TYPE_SCALE.map(([name, cls]) => {
            const spec = tokens.type.tokens.find((token) => token.name === `ds-${name}`)?.value;
            return (
              <Row key={name} name={name} value={spec ? `${spec.size} / ${spec.line} / ${spec.weight}` : undefined} note={x.usage[name]}>
                <p className={cx('break-words text-text', cls)}>{x.sample}</p>
              </Row>
            );
          })}
        </ul>
      </Specimen>
    </LibSection>
  );
}

function SpaceSection() {
  const x = useText(foundationsText).space;
  return (
    <LibSection id="space-shape" title={x.title} lead={x.lead}>
      <Specimen name={x.spacing}>
        <ul>
          {SPACING.map(([step, cls]) => (
            <Row key={step} name={`ds-space-${step}`} value={tokenValue(tokens.spacing.tokens, `ds-space-${step}`)} note={x.spacingUsage[step]}>
              <span aria-hidden="true" className={cx('block h-4 rounded-sm bg-accent', cls)} />
            </Row>
          ))}
        </ul>
      </Specimen>
      <Specimen name={x.radius} className="grid-cols-2 md:grid-cols-3 xl:grid-cols-6">
        {RADII.map((cls) => (
          <div key={cls} className="grid gap-2">
            <span aria-hidden="true" className={cx('block size-20 border-hairline border-line bg-raised', cls)} />
            <p className="type-mono text-text">{cls}</p>
            <p className="type-small text-muted">{x.radiusUsage[cls]}</p>
          </div>
        ))}
      </Specimen>
      <Specimen name={x.borders} className="sm:grid-cols-3">
        {BORDERS.map((cls) => (
          <div key={cls} className="grid gap-2">
            <span aria-hidden="true" className={cx('block h-20 rounded-skin border-text bg-surface', cls)} />
            <p className="type-mono text-text">{cls}</p>
            <p className="type-small text-muted">{x.borderUsage[cls]}</p>
          </div>
        ))}
      </Specimen>
      <Specimen name={x.elevation} className="sm:grid-cols-2 xl:grid-cols-4">
        {SHADOWS.map((cls) => (
          <div key={cls} className="grid gap-3">
            <span aria-hidden="true" className={cx('block h-24 rounded-skin border-hairline border-line bg-raised', cls)} />
            <p className="type-mono text-text">{cls}</p>
            <p className="type-small text-muted">{x.shadowUsage[cls]}</p>
          </div>
        ))}
      </Specimen>
      <Specimen name={x.layers} note={x.layersNote}>
        <ol className="grid gap-2">
          {LAYERS.map((layer, index) => (
            <li key={layer} className={cx('flex flex-wrap items-baseline gap-x-3 rounded-skin border-hairline border-line bg-raised px-4 py-2 shadow-2', LAYER_INDENT[index])}>
              <span className="type-mono text-text">z-{layer}</span>
              <span className="type-caption font-mono text-muted">{tokenValue(tokens.z.tokens, `ds-z-${layer}`)}</span>
              <span className="type-small text-muted">{x.layerUsage[layer]}</span>
            </li>
          ))}
        </ol>
      </Specimen>
    </LibSection>
  );
}

function MotionDemo({ motion }: { motion: (typeof MOTIONS)[number] }) {
  const x = useText(foundationsText).motion;
  const [on, setOn] = useState(false);
  const spec = motionSpec(motion.id);
  const name = `motion-${motion.id}`;
  return (
    <Specimen name={name} note={x.usage[motion.id]}>
      <p className="type-caption font-mono text-muted">
        {x.duration}: {spec.duration} · {x.easing}: {spec.easing}
      </p>
      <div className="flex flex-wrap items-center gap-4">
        <Button variant="secondary" size="sm" aria-pressed={on} onClick={() => setOn((value) => !value)}>
          {on ? x.reset : x.play}
          <span className="sr-only"> {name}</span>
        </Button>
        <div className="h-12 w-40 rounded-skin border-hairline border-line bg-ground p-1">
          <span aria-hidden="true" className={cx('block size-10 rounded-skin', motion.util, on ? motion.on : motion.off)} />
        </div>
      </div>
    </Specimen>
  );
}

function MotionSection() {
  const x = useText(foundationsText).motion;
  return (
    <LibSection id="motion" title={x.title} lead={`${x.lead} ${x.reduced}`}>
      <div className="grid gap-6 lg:grid-cols-2">
        {MOTIONS.map((motion) => (
          <MotionDemo key={motion.id} motion={motion} />
        ))}
      </div>
      <div className="grid gap-6 lg:grid-cols-2">
        <Specimen name={x.focus} note={x.focusNote}>
          <button type="button" className="type-body focus-ring min-h-11 justify-self-start rounded-skin border-hairline border-line bg-raised px-4 text-text">
            {x.focusSample}
          </button>
        </Specimen>
        <Specimen name={x.target} note={x.targetNote}>
          <div className="flex items-center gap-3">
            <span aria-hidden="true" className="flex size-11 items-center justify-center rounded-sm border-strong border-dashed border-accent">
              <Icon name="heart" size="xs" />
            </span>
            <span className="type-mono text-text">{x.targetLabel}</span>
          </div>
        </Specimen>
      </div>
    </LibSection>
  );
}

function BrandSection() {
  const x = useText(foundationsText).brand;
  return (
    <LibSection id="icons-brand" title={x.title} lead={x.lead}>
      <Specimen name={x.icons} note={x.iconsNote(ICON_NAMES.length)}>
        <ul className="grid grid-cols-3 gap-3 sm:grid-cols-4 md:grid-cols-6 xl:grid-cols-8">
          {ICON_NAMES.map((name) => (
            <li key={name} className="flex flex-col items-center gap-2 rounded-skin bg-raised p-3 text-text">
              <Icon name={name} size="lg" />
              <span className="type-caption break-all text-center font-mono text-muted">{name}</span>
            </li>
          ))}
        </ul>
      </Specimen>
      <Specimen name={x.logo}>
        <StateRow label={x.full}>
          <Logo label={x.logoLabel} />
        </StateRow>
        <StateRow label={x.compact}>
          <Logo compact label={x.logoLabel} />
        </StateRow>
        <StateRow label={`${x.mark} · ${x.wordmark}`}>
          <span className="text-text">
            <LogoMark className="size-16" title={x.logoLabel} />
          </span>
          <span className="text-text">
            <Wordmark className="h-8" />
          </span>
        </StateRow>
      </Specimen>
      <Specimen name={x.scenes} note={x.scenesNote} className="grid-cols-2 md:grid-cols-3 xl:grid-cols-6">
        {SCENES.map((scene) => (
          <figure key={scene} className="grid justify-items-center gap-2 rounded-skin bg-raised p-4">
            <Illustration scene={scene} className="h-28 w-auto" />
            <figcaption className="text-center">
              <span className="type-small block text-text">{x.scene[scene]}</span>
              <span className="type-caption block font-mono text-muted">{scene}</span>
            </figcaption>
          </figure>
        ))}
      </Specimen>
    </LibSection>
  );
}

function SkinsSection() {
  const x = useText(foundationsText).skins;
  return (
    <LibSection id="skins" title={x.title} lead={x.lead}>
      <div className="grid gap-4 lg:grid-cols-3">
        {SKINS.map((skin) => (
          <SkinFrame key={skin} skin={skin} className="grid content-start gap-4">
            <p className="type-small text-muted">{x.about[skin]}</p>
            <h3 className="type-heading text-text">{x.sampleHeading}</h3>
            <p className="type-body text-text">{x.sampleBody}</p>
            <div className="flex flex-wrap items-center gap-3">
              <Button variant="primary">{x.sampleButton}</Button>
              <Badge tone="warning">{x.sampleBadge}</Badge>
            </div>
          </SkinFrame>
        ))}
      </div>
      <div className="grid gap-6 lg:grid-cols-2">
        <Specimen name={x.hood} note={x.hoodNote}>
          <HoodMarker on label={x.hoodLabel} className="justify-self-start p-3">
            <p className="type-body text-text">{x.hoodSample}</p>
          </HoodMarker>
        </Specimen>
        <Specimen name={x.variants} note={x.variantsNote}>
          <div className="rounded-skin border-hairline border-line bg-raised p-4 skin-pop:border-strong skin-paper:bg-surface skin-forge:border-l-strong skin-forge:border-l-accent">
            <p className="type-caption font-mono text-muted">skin-forge:border-l-strong · skin-paper:bg-surface · skin-pop:border-strong</p>
          </div>
        </Specimen>
      </div>
    </LibSection>
  );
}

export function FoundationsSection() {
  return (
    <>
      <ColourSection />
      <TypeSection />
      <SpaceSection />
      <MotionSection />
      <BrandSection />
      <SkinsSection />
    </>
  );
}
