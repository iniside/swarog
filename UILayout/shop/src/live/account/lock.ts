/** One lock for the whole browser around everything that writes the refresh cookie. */

const NAME = 'kovan-session';
const KEY = 'kovan-session-lock';
/** Longer than a request's timeout, so a lock is only ever taken over from a tab that died. */
export const LEASE_MS = 20_000;

const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));

function holder(): { owner: string; until: number } | undefined {
  try {
    return JSON.parse(localStorage.getItem(KEY) ?? 'null') ?? undefined;
  } catch {
    return undefined;
  }
}

/** False where storage cannot be written. */
function claim(owner: string): boolean {
  try {
    localStorage.setItem(KEY, JSON.stringify({ owner, until: Date.now() + LEASE_MS }));
    return true;
  } catch {
    return false;
  }
}

/** For a browser without Web Locks (an insecure origin): a lease in localStorage, best effort. It holds no token. */
async function leased<T>(task: () => Promise<T>): Promise<T> {
  const me = `${Date.now()}-${Math.random()}`;
  for (;;) {
    const held = holder();
    if (!held || held.until < Date.now()) {
      if (!claim(me)) return task();
      // Another tab may have written over the claim; the last writer wins.
      await wait(30);
      if (holder()?.owner === me) break;
    } else {
      await wait(50);
    }
  }
  try {
    return await task();
  } finally {
    if (holder()?.owner === me) localStorage.removeItem(KEY);
  }
}

export function browserLock<T>(task: () => Promise<T>): Promise<T> {
  if (typeof navigator !== 'undefined' && navigator.locks) return navigator.locks.request(NAME, task) as Promise<T>;
  return leased(task);
}
