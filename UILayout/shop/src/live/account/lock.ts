/** One lock for the whole browser around everything that writes the refresh cookie. */

const NAME = 'kovan-session';
const KEY = 'kovan-session-lock';
/** The holder renews its lease, so only the lock of a tab that died is taken over. */
export const LEASE_MS = 20_000;

const wait = (ms: number) => new Promise((done) => setTimeout(done, ms));

function holder(): { owner: string; until: number } | undefined {
  try {
    return JSON.parse(localStorage.getItem(KEY) ?? 'null') ?? undefined;
  } catch {
    return undefined;
  }
}

/** A lease no live tab could have written (no numeric end, or one further ahead than a lease, as after the clock was set back) is free. */
function taken(held: { until?: unknown } | undefined): boolean {
  const now = Date.now();
  return typeof held?.until === 'number' && held.until >= now && held.until <= now + LEASE_MS;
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
    if (!taken(holder())) {
      if (!claim(me)) return task();
      // Another tab may have written over the claim; the last writer wins.
      await wait(30);
      if (holder()?.owner === me) break;
    } else {
      await wait(50);
    }
  }
  // A task of several requests may outlast one lease.
  const beat = setInterval(() => holder()?.owner === me && claim(me), LEASE_MS / 4);
  try {
    return await task();
  } finally {
    clearInterval(beat);
    if (holder()?.owner === me) localStorage.removeItem(KEY);
  }
}

export function browserLock<T>(task: () => Promise<T>): Promise<T> {
  if (typeof navigator !== 'undefined' && navigator.locks) return navigator.locks.request(NAME, task) as Promise<T>;
  return leased(task);
}
