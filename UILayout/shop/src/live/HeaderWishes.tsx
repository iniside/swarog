import { Heart } from 'lucide-react';
import { Link } from 'react-router';
import { useText } from '../i18n/core';
import { navText } from '../i18n/nav';
import { useWishes, wishCount } from './wishes';

/** The way to the list of wishes, with its count. */
export function HeaderWishes() {
  const x = useText(navText);
  const count = useWishes(wishCount);
  return (
    <Link to="/wishlist" aria-label={count > 0 ? `${x.wishlist}, ${x.wishCount(count)}` : x.wishlist} className="focus-ring inline-flex min-h-11 min-w-11 items-center justify-center gap-1 rounded-sm type-small font-semibold hover:text-accent">
      <Heart aria-hidden="true" className="size-5" />
      {count > 0 && <span className="rounded-pill bg-accent px-2 tabular-nums text-on-accent">{count}</span>}
    </Link>
  );
}
