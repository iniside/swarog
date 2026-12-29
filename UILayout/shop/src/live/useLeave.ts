import { useEffect, useRef, useState } from 'react';
import { leave } from './checkout/leave';

/** Leaves for the provider's page, unless the page that asks is gone: signed out or left meanwhile, nobody is sent away. */
export function useLeave() {
  const [leaving, setLeaving] = useState(false);
  const here = useRef(true);
  useEffect(() => {
    here.current = true;
    // Back from the provider's page, the browser may show this one as it was left.
    const restored = (event: PageTransitionEvent) => {
      if (event.persisted) setLeaving(false);
    };
    window.addEventListener('pageshow', restored);
    return () => {
      here.current = false;
      window.removeEventListener('pageshow', restored);
    };
  }, []);
  const go = (url: string) => {
    if (!here.current) return;
    setLeaving(true);
    leave(url);
  };
  return { leaving, go };
}
