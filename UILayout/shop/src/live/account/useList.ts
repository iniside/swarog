import { useCallback, useEffect, useRef, useState } from 'react';
import type { Async } from '../../lib/useAsync';

/** A list read from the server; reading it again keeps it on the page, and only the newest read counts. */
export function useList<T>(load: () => Promise<T[]>, key?: string) {
  const [state, setState] = useState<Async<T[]>>({ status: 'loading' });
  const newest = useRef(0);
  const read = useCallback(() => {
    const turn = ++newest.current;
    return load().then(
      (data) => void (turn === newest.current && setState({ status: 'ready', data })),
      (error) => void (turn === newest.current && setState((now) => (now.status === 'ready' ? now : { status: 'error', error }))),
    );
  }, [load]);
  useEffect(() => void read(), [read, key]);
  const retry = () => {
    setState({ status: 'loading' });
    void read();
  };
  /** Takes off the page what is known to be gone, whether or not the next read succeeds. */
  const remove = useCallback((gone: (item: T) => boolean) => setState((now) => (now.status === 'ready' ? { status: 'ready', data: now.data.filter((item) => !gone(item)) } : now)), []);
  return { state, read, retry, remove };
}
