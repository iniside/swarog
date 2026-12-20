import { useState } from 'react';
import { AnimatePresence, motion, useReducedMotion } from 'motion/react';
import { Box } from 'lucide-react';
import { ImageSlot } from '@kovan/ds/components/Product';
import { Viewer3D } from '@kovan/ds/components/Viewer3D';
import { cx } from '@kovan/ds/lib/cx';
import type { Family } from '../../api/contract/catalog';
import { useT, useText } from '../../i18n';
import { productText } from '../../i18n/product';

type Wood = 'oak' | 'walnut' | 'ash';
type Finish = 'satin' | 'forge';

const woods: Wood[] = ['oak', 'walnut', 'ash'];
const finishes: Finish[] = ['satin', 'forge'];

export interface GalleryProps {
  family: Family;
  options: Record<string, string>;
  engraving: string;
  threeD: boolean;
  onThreeD: (on: boolean) => void;
}

export function Gallery({ family, options, engraving, threeD, onThreeD }: GalleryProps) {
  const { t, pick } = useT();
  const text = useText(productText);
  const reduce = useReducedMotion();
  const [active, setActive] = useState(0);
  const name = pick(family.name);
  const views = t.product.views;
  const wood = family.axes.some((a) => a.id === 'wood') ? woods.find((w) => w === options.wood) : undefined;
  const finish = family.axes.some((a) => a.id === 'finish') ? finishes.find((f) => f === options.finish) : undefined;
  const fade = reduce ? { initial: false, animate: { opacity: 1 }, exit: { opacity: 1 } } : { initial: { opacity: 0, scale: 0.985 }, animate: { opacity: 1, scale: 1 }, exit: { opacity: 0, scale: 0.985 } };

  const thumb = (selected: boolean) =>
    cx(
      'focus-ring relative flex min-h-11 items-center justify-center rounded-skin border-skin transition motion-strike duration-quick',
      selected ? 'border-accent shadow-glow' : 'border-transparent hover:border-line',
    );

  return (
    <section aria-label={text.gallery} className="flex flex-col gap-3 lg:sticky lg:top-24 lg:self-start">
      <div className="relative">
        <AnimatePresence mode="wait" initial={false}>
          {threeD ? (
            <motion.div key="3d" {...fade} transition={{ duration: 0.35, ease: [0.2, 0.8, 0.2, 1] }}>
              <Viewer3D
                shape={family.shape}
                alt={name}
                model={family.model}
                wood={wood}
                finish={finish}
                engraving={family.engravable && engraving.trim() ? engraving.trim() : undefined}
                ratio="square"
                labels={text.viewer}
              />
            </motion.div>
          ) : (
            <motion.div key={`view-${active}`} {...fade} transition={{ duration: 0.35, ease: [0.2, 0.8, 0.2, 1] }}>
              <ImageSlot shape={family.shape} alt={`${name}, ${views[active] ?? ''}`} lit caption={views[active]} />
            </motion.div>
          )}
        </AnimatePresence>
      </div>
      <div className="grid grid-cols-5 gap-2" role="group" aria-label={text.gallery}>
        {views.map((view, index) => (
          <button
            key={view}
            type="button"
            aria-pressed={!threeD && index === active}
            aria-label={text.showView(view)}
            onClick={() => {
              setActive(index);
              onThreeD(false);
            }}
            className={thumb(!threeD && index === active)}
          >
            <ImageSlot shape={family.shape} alt="" />
          </button>
        ))}
        <button type="button" aria-pressed={threeD} onClick={() => onThreeD(true)} className={cx(thumb(threeD), 'aspect-square flex-col gap-1 bg-raised text-muted hover:text-text', threeD && 'text-accent')}>
          <Box aria-hidden="true" className="size-6" />
          <span className="type-caption">{text.view3d}</span>
        </button>
      </div>
    </section>
  );
}
