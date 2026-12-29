import { useEffect, useRef } from 'react';
import { useAsync } from '../../lib/useAsync';
import { loadMe } from './me';
import type { Me } from './me';
import { useAccount } from './session';

/**
 * Who the signed-in customer is; with `ask` false it stays loading. A guest is read again when their session changes. An
 * account never turns into a guest, so it is left alone and a form drawn from it keeps what was typed.
 */
export function useMe(as?: string, ask = true) {
  const { renewed } = useAccount();
  const me = useAsync(() => (ask ? loadMe(as) : new Promise<Me>(() => {})), [as, ask]);
  const { reload } = me;
  const settled = me.status === 'ready' && !me.data.guest;
  const seen = useRef(renewed);
  useEffect(() => {
    if (seen.current === renewed) return;
    seen.current = renewed;
    if (!settled) reload();
  }, [renewed, settled, reload]);
  return me;
}
