import { useEffect, useState } from 'react';
import { nextAmbientDelay, nextAmbientEvent } from '../../api/mock/seed/events';
import { emit } from '../../state/hood';

export function useAmbient(active: boolean) {
  useEffect(() => {
    if (!active) return;
    let timer = 0;
    const schedule = () => {
      timer = window.setTimeout(() => {
        if (!document.hidden) emit(nextAmbientEvent());
        schedule();
      }, nextAmbientDelay());
    };
    schedule();
    return () => window.clearTimeout(timer);
  }, [active]);
}

export function useMedia(query: string) {
  const [match, setMatch] = useState(() => typeof window !== 'undefined' && window.matchMedia(query).matches);
  useEffect(() => {
    const list = window.matchMedia(query);
    const update = () => setMatch(list.matches);
    update();
    list.addEventListener('change', update);
    return () => list.removeEventListener('change', update);
  }, [query]);
  return match;
}
