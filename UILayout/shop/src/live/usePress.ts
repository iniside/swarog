import { useEffect, useRef, useState } from 'react';

/** One press at a time, and no word to a page that is gone. */
export function usePress() {
  const running = useRef(false);
  const here = useRef(true);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    here.current = true;
    return () => {
      here.current = false;
    };
  }, []);
  async function press<T>(run: () => Promise<T>, done: (value: T) => void, failed: (error: unknown) => void) {
    if (running.current) return;
    running.current = true;
    setBusy(true);
    let answer: { value: T } | { error: unknown };
    try {
      answer = { value: await run() };
    } catch (error) {
      answer = { error };
    }
    running.current = false;
    if (!here.current) return;
    setBusy(false);
    if ('value' in answer) done(answer.value);
    else failed(answer.error);
  }
  return { busy, press };
}
