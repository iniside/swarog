import { useRef, useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Badge, Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Modal } from '@kovan/ds/components/Overlay';
import { StateView } from '../../app/StateView';
import { useI18n, useText } from '../../i18n/core';
import { describeAgent } from './agent';
import { listSessions, revokeSession } from './me';
import type { SessionEntry } from './me';
import { pagesText } from './pagesText';
import { securityText } from './securityText';
import type { SecurityText } from './securityText';
import { session, useAccount } from './session';
import { accountText } from './text';
import { useList } from './useList';
import { useMe } from './useMe';

function nameOf(text: SecurityText, entry: SessionEntry) {
  if (!entry.user_agent) return text.unknownBrowser;
  const { browser, system } = describeAgent(entry.user_agent);
  return system ? text.on(browser, system) : browser;
}

export function SessionsPage() {
  const text = useText(securityText);
  const shared = useText(pagesText);
  const account = useText(accountText);
  const { date } = useI18n();
  const { sid } = useAccount();
  // A new session of this user, as after a sign-in in another tab, changes the list.
  const { state, read, retry, remove } = useList(listSessions, sid);
  const me = useMe();
  const turns = useRef(0);
  const [ending, setEnding] = useState<{ entry: SessionEntry; turn: number; busy: boolean }>();
  const [failed, setFailed] = useState(false);

  async function end({ entry, turn }: { entry: SessionEntry; turn: number }) {
    setEnding({ entry, turn, busy: true });
    setFailed(false);
    if (entry.id === sid) {
      // Ends this browser's login, here and in the other tabs.
      const status = await session.signOut();
      if (status !== 204 && status !== 404) setFailed(true);
    } else {
      await revokeSession(entry.id).then(
        () => remove((other) => other.id === entry.id),
        () => setFailed(true),
      );
      await read();
    }
    setEnding((now) => (now?.turn === turn ? undefined : now));
  }

  return (
    <>
      <div className="flex flex-col gap-2">
        <h1 className="type-display-lg">{text.sessions}</h1>
        <p className="text-muted">{text.sessionsLead}</p>
      </div>
      {failed && (
        <div role="alert">
          <Banner tone="warning" title={text.endFailed} />
        </div>
      )}
      <StateView state={state} reload={retry} skeleton={<Skeleton className="h-40 w-full" label={shared.loading} />}>
        {(entries) => (
          <ul aria-label={text.sessionsLabel} className="flex flex-col gap-4">
            {entries.map((entry) => (
              <li key={entry.id} className={`flex flex-col items-start gap-3 rounded-skin border-skin bg-surface p-5 sm:flex-row sm:justify-between ${entry.id === sid ? 'border-accent' : 'border-line'}`}>
                <div className="flex min-w-0 flex-col gap-1">
                  <div className="flex flex-wrap items-center gap-3">
                    <h2 className="min-w-0 break-words type-title">{nameOf(text, entry)}</h2>
                    {entry.id === sid && <Badge tone="accent">{text.thisSession}</Badge>}
                  </div>
                  <p className="break-words text-muted">{entry.ip ? text.address(entry.ip) : text.noAddress}</p>
                  <p className="text-muted">{text.lastUsed(date(Date.parse(entry.last_used_at)))}</p>
                  <p className="type-caption text-muted">
                    {text.since(date(Date.parse(entry.created_at)))} · {text.through(entry.client_name)}
                  </p>
                </div>
                <Button variant="secondary" aria-label={text.endLabel(nameOf(text, entry))} onClick={() => setEnding({ entry, turn: ++turns.current, busy: false })}>
                  {text.end}
                </Button>
              </li>
            ))}
          </ul>
        )}
      </StateView>
      <Modal
        open={ending !== undefined}
        onClose={() => setEnding(undefined)}
        title={text.endTitle}
        closeLabel={shared.close}
        footer={
          <>
            <Button variant="ghost" onClick={() => setEnding(undefined)}>
              {shared.cancel}
            </Button>
            <Button variant="danger" loading={ending?.busy} disabled={ending?.entry.id === sid && me.status === 'loading'} onClick={() => ending && void end(ending)}>
              {text.end}
            </Button>
          </>
        }
      >
        {ending &&
          (ending.entry.id === sid ? (
            <p>
              {text.endCurrent} {me.status === 'loading' ? account.checking : me.status === 'error' ? account.leaveUnread : me.data.guest && text.endGuest}
            </p>
          ) : (
            <p>{text.endOther(nameOf(text, ending.entry))}</p>
          ))}
      </Modal>
    </>
  );
}
