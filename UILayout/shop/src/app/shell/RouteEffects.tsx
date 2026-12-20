import { useEffect, useRef } from 'react';
import { useLocation } from 'react-router';

const WAIT_MS = 4000;

function focusHeading(heading: HTMLElement) {
  if (!heading.hasAttribute('tabindex')) heading.tabIndex = -1;
  heading.classList.add('outline-none');
  heading.focus({ preventScroll: true });
}

export function RouteEffects() {
  const { pathname } = useLocation();
  const first = useRef(true);
  useEffect(() => {
    window.scrollTo(0, 0);
    if (first.current) {
      first.current = false;
      return;
    }
    const main = document.getElementById('main');
    if (!main) return;
    const find = () => main.querySelector<HTMLElement>('h1');
    let observer: MutationObserver | undefined;
    let timeout: number | undefined;
    const frame = window.requestAnimationFrame(() => {
      const found = find();
      if (found) {
        focusHeading(found);
        return;
      }
      observer = new MutationObserver(() => {
        const heading = find();
        if (!heading) return;
        observer?.disconnect();
        window.clearTimeout(timeout);
        focusHeading(heading);
      });
      observer.observe(main, { childList: true, subtree: true });
      timeout = window.setTimeout(() => observer?.disconnect(), WAIT_MS);
    });
    return () => {
      window.cancelAnimationFrame(frame);
      observer?.disconnect();
      window.clearTimeout(timeout);
    };
  }, [pathname]);
  return null;
}
