import { Heart } from 'lucide-react';
import { Button } from '@kovan/ds/components/Button';
import { useToast } from '@kovan/ds/components/Overlay';
import { cx } from '@kovan/ds/lib/cx';
import { browseText } from '../i18n/browse';
import { useText } from '../i18n/core';
import { productText } from '../i18n/product';
import { isWished, setWish, useWishes } from './wishes';
import type { WishTarget } from './wishes';
import { wishText } from './wishText';

/** The pressed state of a family's heart, and the press; `said` words a press that went through. */
function useHeart(target: WishTarget, name: string, said: { added: string; removed: string }) {
  const x = useText(wishText);
  const toast = useToast();
  const on = useWishes((state) => isWished(state, target));
  const press = async () => {
    const outcome = await setWish(target, !on);
    if (outcome === 'done') toast({ tone: on ? 'neutral' : 'success', title: on ? said.removed : said.added, body: name, ttlMs: 3000 });
    else if (outcome === 'full') toast({ tone: 'warning', title: x.full, body: name });
    else if (outcome === 'failed') toast({ tone: 'danger', title: on ? x.removeFailed : x.addFailed, body: name });
  };
  return { on, press: () => void press() };
}

/** The heart of a listing card. */
export function HeartIcon({ target, name }: { target: WishTarget; name: string }) {
  const text = useText(browseText).quick;
  const { on, press } = useHeart(target, name, { added: text.wished, removed: text.unwished });
  return (
    <button
      type="button"
      aria-pressed={on}
      aria-label={on ? text.unwishFor(name) : text.wishFor(name)}
      onClick={press}
      className={cx('focus-ring ml-auto flex size-11 items-center justify-center rounded-skin border-skin transition motion-strike', on ? 'border-accent text-accent' : 'border-line text-muted hover:border-text hover:text-text')}
    >
      <Heart aria-hidden="true" className={cx('size-5', on && 'fill-current')} />
    </button>
  );
}

/** The heart of the product page. */
export function HeartButton({ target, name }: { target: WishTarget; name: string }) {
  const text = useText(productText);
  const { on, press } = useHeart(target, name, { added: text.wishAdded, removed: text.wishRemoved });
  const label = on ? text.wished : text.wish;
  return (
    <Button variant="secondary" className="w-fit" aria-pressed={on} aria-label={`${label}: ${name}`} onClick={press} iconStart={<Heart aria-hidden="true" className={cx('size-5 transition motion-strike', on && 'fill-accent text-accent')} />}>
      {label}
    </Button>
  );
}
