import { useEffect, useRef, useState } from 'react';
import { Button } from '@kovan/ds/components/Button';
import { Badge, Banner, Skeleton } from '@kovan/ds/components/Feedback';
import { Modal } from '@kovan/ds/components/Overlay';
import { Empty, StateView } from '../../app/StateView';
import { useText } from '../../i18n/core';
import { cardName, expiryOf, paymentMethodsText, usedByText } from '../../i18n/paymentMethods';
import type { Async } from '../../lib/useAsync';
import { loadPaymentMethods, removePaymentMethod, usePaymentMethods } from '../paymentMethods';
import type { PaymentMethod } from '../paymentMethods';
import { useSavingReturn } from '../savingReturn';
import type { SavingNews } from '../savingReturn';
import { usePress } from '../usePress';
import { AddMethodDialog } from './AddMethodDialog';
import { useAccount } from './session';

const reload = () => void loadPaymentMethods();

export function PaymentMethodsPage() {
  const x = useText(paymentMethodsText);
  const { userId } = useAccount();
  const { armed, methods, loading } = usePaymentMethods();
  const { news, again } = useSavingReturn(userId);
  const { busy, press } = usePress();
  const [adding, setAdding] = useState(false);
  const [removing, setRemoving] = useState<PaymentMethod>();
  const [gone, setGone] = useState<string>();
  const [told, setTold] = useState<'removed' | 'failed'>();
  const heading = useRef<HTMLHeadingElement>(null);

  useEffect(() => {
    reload();
    // Another tab may have saved or removed one meanwhile.
    const shown = () => {
      if (document.visibilityState !== 'visible') return;
      reload();
      again();
    };
    document.addEventListener('visibilitychange', shown);
    return () => document.removeEventListener('visibilitychange', shown);
  }, [again]);

  const remove = (method: PaymentMethod) =>
    press(
      () => removePaymentMethod(method.id, userId),
      (done) => {
        setRemoving(undefined);
        setTold(done ? 'removed' : 'failed');
        // The button that opened the question may be gone with the card.
        if (done) {
          setGone(method.id);
          heading.current?.focus();
        }
      },
      () => setTold('failed'),
    );

  const add = (className?: string) => armed && (
    <Button
      className={className}
      onClick={() => {
        setTold(undefined);
        setAdding(true);
      }}
    >
      {x.add}
    </Button>
  );
  const state: Async<PaymentMethod[]> = methods ? { status: 'ready', data: methods } : loading ? { status: 'loading' } : { status: 'error', error: undefined };

  return (
    <>
      <div className="flex flex-col gap-2">
        <h1 ref={heading} tabIndex={-1} className="focus-ring rounded-sm type-display-lg">
          {x.title}
        </h1>
        <p className="text-muted">{x.lead}</p>
      </div>
      {news && !(news.kind === 'saved' && news.method && news.method.id === gone) && <SavingNote news={news} again={again} />}
      {told === 'failed' && <Banner tone="danger" title={x.removeFailed} />}
      <p role="status" className="empty:hidden">
        {told === 'removed' && x.removed}
      </p>
      <StateView state={state} reload={reload} skeleton={<Skeleton className="h-40 w-full" label={x.loading} />}>
        {(cards) => (
          <>
            {armed === undefined && !loading && (
              <Banner tone="warning" title={x.unsure} action={<Button variant="secondary" onClick={reload}>{x.retry}</Button>} />
            )}
            {cards.length === 0 && armed !== undefined && <Empty title={armed ? x.emptyTitle : x.notNowEmpty} body={armed ? x.emptyBody : x.notNowEmptyBody} action={add()} />}
            {cards.length > 0 && (
              <>
                {add('self-start')}
                {armed === false && <p className="text-muted">{x.notNow}</p>}
                <ul aria-label={x.listLabel} className="grid gap-4 md:grid-cols-2">
                  {cards.map((card) => (
                    <li key={card.id} className="flex flex-col gap-4 rounded-skin border-skin border-line bg-surface p-5">
                      <div className="flex items-start justify-between gap-3">
                        <h2 className="min-w-0 break-words type-title">{cardName(x, card)}</h2>
                        {card.expired && <Badge tone="warning">{x.expired}</Badge>}
                      </div>
                      <p className="text-muted">{(card.expired ? x.expiredOn : x.expires)(expiryOf(card))}</p>
                      <Button
                        variant="ghost"
                        className="mt-auto self-start"
                        aria-label={x.removeLabel(cardName(x, card))}
                        onClick={() => {
                          setTold(undefined);
                          setRemoving(card);
                        }}
                      >
                        {x.remove}
                      </Button>
                    </li>
                  ))}
                </ul>
              </>
            )}
          </>
        )}
      </StateView>
      {adding && <AddMethodDialog userId={userId} onClose={() => setAdding(false)} />}
      <Modal
        open={removing !== undefined}
        onClose={() => {
          if (!busy) setRemoving(undefined);
        }}
        title={x.removeTitle}
        closeLabel={x.close}
        footer={
          <>
            <Button variant="ghost" disabled={busy} onClick={() => setRemoving(undefined)}>
              {x.cancel}
            </Button>
            <Button variant="danger" loading={busy} onClick={() => removing && void remove(removing)}>
              {x.remove}
            </Button>
          </>
        }
      >
        {removing && (
          <p>
            {x.removeBody(cardName(x, removing))} {usedByText(x, removing.schedules)}
          </p>
        )}
      </Modal>
    </>
  );
}

/** What became of the card somebody came back from the provider with. */
export function SavingNote({ news, again }: { news: SavingNews; again: () => void }) {
  const x = useText(paymentMethodsText);
  const check = (
    <Button variant="secondary" onClick={again}>
      {x.checkAgain}
    </Button>
  );
  const [tone, title, body, action] = {
    asking: ['info', x.asking, undefined, undefined] as const,
    saved: ['success', x.saved, news.kind === 'saved' && news.method ? x.savedBody(cardName(x, news.method)) : x.savedGone, undefined] as const,
    declined: ['danger', x.declined, x.declinedBody, undefined] as const,
    ended: ['info', x.ended, x.endedBody, undefined] as const,
    gone: ['warning', x.gone, x.goneBody, undefined] as const,
    waiting: ['info', x.waiting, x.waitingBody, check] as const,
    unanswered: ['warning', x.unanswered, x.unansweredBody, check] as const,
  }[news.kind];
  return (
    <Banner tone={tone} title={title} action={action}>
      {body}
    </Banner>
  );
}
