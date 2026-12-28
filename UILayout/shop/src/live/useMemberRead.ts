/** What only some roles of a company are shown. */
import { useCallback, useEffect, useRef, useState } from 'react';
import { statusOf } from './account/api';
import { loadMemberships } from './memberships';

export interface MemberRead<T> {
  /** `stale`: the last read failed, and `data` is of an earlier one. `shut`: the server does not show it. */
  read: 'loading' | 'failed' | 'shut' | 'stale' | 'ready';
  data?: T;
  reload: () => Promise<void>;
  /** Shows what a change was answered with; a read still on its way is older and is dropped. */
  put: (data: T) => void;
}

/** It is read anew whenever `load` is another function. */
export function useMemberRead<T>(load: () => Promise<T>): MemberRead<T> {
  const [state, setState] = useState<Omit<MemberRead<T>, 'reload' | 'put'>>({ read: 'loading' });
  const newest = useRef(0);
  const reload = useCallback(async () => {
    const turn = ++newest.current;
    setState((now) => (now.data === undefined ? { read: 'loading' } : now));
    try {
      const data = await load();
      if (turn === newest.current) setState({ read: 'ready', data });
    } catch (error) {
      if (turn !== newest.current) return;
      const status = statusOf(error);
      if (status === 403 || status === 404) {
        // The caller's own place in the company changed: what was shown goes, and their role is read again.
        setState({ read: 'shut' });
        void loadMemberships();
      } else setState((now) => (now.data === undefined ? { read: 'failed' } : { ...now, read: 'stale' }));
    }
  }, [load]);
  useEffect(() => {
    void reload();
    return () => void newest.current++;
  }, [reload]);
  const put = useCallback((data: T) => {
    newest.current++;
    setState({ read: 'ready', data });
  }, []);
  return { ...state, reload, put };
}
