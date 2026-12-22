import { Component, Suspense, lazy, useState } from 'react';
import type { ReactNode } from 'react';
import { Box } from 'lucide-react';
import { ImageSlot } from '@kovan/ds/components/Product';
import { cx } from '@kovan/ds/lib/cx';
import { useI18n, useText } from '../i18n/core';
import type { LiveMedia } from './catalog';
import { localized } from './family';
import { liveText } from './text';

const ModelView = lazy(() => import('./ModelView'));

/** The view's code can fail to arrive; the picture then stays. */
class Arrives extends Component<{ otherwise: ReactNode; children: ReactNode }, { failed: boolean }> {
  state = { failed: false };
  static getDerivedStateFromError() {
    return { failed: true };
  }
  render() {
    return this.state.failed ? this.props.otherwise : this.props.children;
  }
}

const thumb = (selected: boolean) =>
  cx(
    'focus-ring flex aspect-square min-h-11 flex-col items-center justify-center gap-1 rounded-skin border-skin transition motion-strike duration-quick',
    selected ? 'border-accent shadow-glow' : 'border-transparent hover:border-line',
  );

/** The pictures and the model of one variant; `of` names it, so another one starts at its first picture. */
export function Gallery({ of, media, name }: { of: string; media: LiveMedia[]; name: string }) {
  const { lang } = useI18n();
  const x = useText(liveText);
  const [shown, setShown] = useState({ of, index: 0, threeD: false });
  if (shown.of !== of) setShown({ of, index: 0, threeD: false });

  const pictures = media.filter((item) => item.kind === 'image');
  const model = media.find((item) => item.kind === 'model');
  const index = shown.index < pictures.length ? shown.index : 0;
  const picture = pictures[index];
  const alt = (item: LiveMedia | undefined) => (item ? localized(item.alt, lang, name) : name);
  const slot = (caption?: string) => <ImageSlot shape="neutral" image={picture?.path} alt={alt(picture)} caption={caption} />;
  const stand = (state: 'loading' | 'failed') => slot(state === 'loading' ? x.modelLoading : x.modelUnavailable);
  const threeD = shown.threeD && model !== undefined;

  return (
    <div role="group" aria-label={x.gallery} className="flex min-w-0 flex-col gap-3">
      {threeD ? (
        <Arrives key={model.path} otherwise={stand('failed')}>
          <Suspense fallback={stand('loading')}>
            <ModelView model={model.path} alt={alt(model)} stand={stand} />
          </Suspense>
        </Arrives>
      ) : (
        slot()
      )}
      {model || pictures.length > 1 ? (
        <div className="grid grid-cols-5 gap-2">
          {pictures.map((item, n) => (
            <button
              // A file can be listed twice.
              key={n}
              type="button"
              aria-pressed={!threeD && n === index}
              aria-label={x.showPicture(n + 1, pictures.length)}
              onClick={() => setShown({ of, index: n, threeD: false })}
              className={thumb(!threeD && n === index)}
            >
              <ImageSlot shape="neutral" image={item.path} alt="" />
            </button>
          ))}
          {model ? (
            <button type="button" aria-pressed={threeD} onClick={() => setShown({ of, index, threeD: true })} className={cx(thumb(threeD), 'bg-raised text-muted hover:text-text', threeD && 'text-accent')}>
              <Box aria-hidden="true" className="size-6" />
              <span className="type-caption">{x.view3d}</span>
            </button>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}
