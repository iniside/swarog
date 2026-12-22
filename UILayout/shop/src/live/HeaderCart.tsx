import { useRef } from 'react';
import { Link } from 'react-router';
import { useText } from '../i18n/core';
import { countOf, useCart } from './cart';
import { cartText } from './cartText';

/** The way to the cart, with its count. A change of the count, from this tab or another, is announced. */
export function HeaderCart() {
  const x = useText(cartText);
  const count = useCart((s) => countOf(s.lines));
  const first = useRef(count);
  const changed = useRef(false);
  changed.current ||= count !== first.current;
  return (
    <>
      <Link to="/cart" aria-label={x.headerCart(count)} className="focus-ring inline-flex min-h-11 items-center gap-1 rounded-sm type-small font-semibold hover:text-accent">
        {x.cart}
        {count > 0 && <span className="rounded-pill bg-accent px-2 tabular-nums text-on-accent">{count}</span>}
      </Link>
      {/* Silent on arrival: only a change is news. */}
      <span aria-live="polite" className="sr-only">
        {changed.current ? x.headerCart(count) : ''}
      </span>
    </>
  );
}
