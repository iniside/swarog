import { useEffect, useState } from 'react';
import { useReducedMotion } from 'motion/react';

export function useThinking(key: unknown, ms = 900): boolean {
  const [thinking, setThinking] = useState(true);
  useEffect(() => {
    setThinking(true);
    const id = window.setTimeout(() => setThinking(false), ms);
    return () => window.clearTimeout(id);
  }, [key, ms]);
  return thinking;
}

export function useStream(text: string, active = true, charsPerTick = 3): { shown: string; done: boolean } {
  const reduced = useReducedMotion();
  const [count, setCount] = useState(0);
  useEffect(() => {
    setCount(0);
    if (!active || reduced) return;
    const id = window.setInterval(() => {
      setCount((n) => {
        if (n >= text.length) {
          window.clearInterval(id);
          return n;
        }
        return n + charsPerTick;
      });
    }, 16);
    return () => window.clearInterval(id);
  }, [text, active, reduced, charsPerTick]);
  if (!active) return { shown: '', done: false };
  if (reduced) return { shown: text, done: true };
  return { shown: text.slice(0, count), done: count >= text.length };
}
