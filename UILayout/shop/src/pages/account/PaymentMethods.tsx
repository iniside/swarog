import { useState } from 'react';
import { CreditCard, Plus, Trash2 } from 'lucide-react';
import { Button } from '@kovan/ds/components/Button';
import { Checkbox } from '@kovan/ds/components/Choice';
import { Badge } from '@kovan/ds/components/Feedback';
import { Modal, useToast } from '@kovan/ds/components/Overlay';
import { accountApi, useAccount } from '../../api/account';
import type { SavedCard } from '../../api/contract/account';
import { Empty, StateView } from '../../app/StateView';
import { PageHeader, RowsSkeleton, live, useAction, useCustomerId } from '../../features/account/shared';
import { useText } from '../../i18n';
import { cardName, expiryOf, paymentMethodsText, usedByText } from '../../i18n/paymentMethods';
import { useAsync } from '../../lib/useAsync';

// The text a customer agrees to comes from the server (modules/payments/src/consent.rs).
const consentText = {
  en: 'I agree that my card is saved at the payment provider and charged without me taking part, only for what I order as repeated, such as a subscription. Each such order is charged at most once in the period I choose for it, never more often than once a week. I see the amount before I order, and I am told of a change of it before I am charged. I can end the order or remove the card in my account at any time: from then on nothing more is charged to it.',
  pl: 'Zgadzam się na zapisanie mojej karty u operatora płatności i na pobieranie z niej opłat bez mojego udziału, wyłącznie za to, co zamówię jako powtarzane, na przykład za subskrypcję. Każde takie zamówienie jest opłacane najwyżej raz w okresie, który przy nim wybiorę, nie częściej niż raz w tygodniu. Kwotę widzę przed złożeniem zamówienia, a o jej zmianie dowiem się przed pobraniem opłaty. W każdej chwili mogę zakończyć zamówienie albo usunąć kartę na swoim koncie: od tej chwili nic więcej nie zostanie z niej pobrane.',
};

const named = ({ brand, last_four }: SavedCard) => ({ brand, lastFour: last_four });

export function PaymentMethods() {
  const x = useText(paymentMethodsText);
  const consent = useText(consentText);
  const id = useCustomerId();
  const toast = useToast();
  const { busy, run } = useAction();
  const state = useAsync(() => accountApi.savedCards(id), [id]);
  const view = live(state, useAccount((s) => s.records[id])?.savedCards);
  const [adding, setAdding] = useState(false);
  const [agreed, setAgreed] = useState(false);
  const [removing, setRemoving] = useState<SavedCard>();

  const open = () => {
    setAgreed(false);
    setAdding(true);
  };
  const add = () =>
    run('add', () => accountApi.saveCard(id), (card) => {
      setAdding(false);
      toast({ tone: 'success', title: x.saved, body: x.savedBody(cardName(x, named(card))) });
      state.reload();
    });
  const remove = (card: SavedCard) =>
    run('remove', () => accountApi.removeCard(id, card.id), () => {
      setRemoving(undefined);
      toast({ title: x.removed });
    });

  const button = (
    <Button iconStart={<Plus aria-hidden="true" className="size-5" />} onClick={open}>
      {x.add}
    </Button>
  );
  return (
    <div className="flex flex-col gap-8">
      <PageHeader title={x.title} lead={x.lead} action={view.status === 'ready' && view.data.length > 0 ? button : undefined} />
      <StateView state={view} reload={state.reload} skeleton={<RowsSkeleton rows={2} label={x.loading} />}>
        {(cards) =>
          cards.length === 0 ? (
            <Empty title={x.emptyTitle} body={x.emptyBody} action={button} />
          ) : (
            <ul aria-label={x.listLabel} className="grid gap-4 md:grid-cols-2">
              {cards.map((card) => (
                <li key={card.id} className="flex flex-col gap-4 rounded-skin border-skin border-line bg-surface p-5">
                  <div className="flex items-start justify-between gap-3">
                    <div className="flex min-w-0 items-center gap-3">
                      <CreditCard aria-hidden="true" className="size-5 shrink-0 text-muted" />
                      <h2 className="type-title">{cardName(x, named(card))}</h2>
                    </div>
                    {card.state === 'expired' && <Badge tone="warning">{x.expired}</Badge>}
                  </div>
                  <p className="text-muted">{(card.state === 'expired' ? x.expiredOn : x.expires)(expiryOf({ month: card.expiry_month, year: card.expiry_year }))}</p>
                  <Button variant="ghost" className="mt-auto self-start text-danger" iconStart={<Trash2 aria-hidden="true" className="size-4" />} aria-label={x.removeLabel(cardName(x, named(card)))} onClick={() => setRemoving(card)}>
                    {x.remove}
                  </Button>
                </li>
              ))}
            </ul>
          )
        }
      </StateView>
      <Modal
        open={adding}
        onClose={() => setAdding(false)}
        title={x.addTitle}
        closeLabel={x.close}
        footer={
          <div className="flex flex-wrap justify-end gap-2">
            <Button variant="ghost" onClick={() => setAdding(false)}>
              {x.cancel}
            </Button>
            <Button loading={busy === 'add'} disabled={!agreed} onClick={() => void add()}>
              {x.goOn}
            </Button>
          </div>
        }
      >
        <div className="flex flex-col gap-4">
          <p>{x.addLead}</p>
          <section aria-label={x.consentLabel} className="rounded-skin border-skin border-line bg-raised p-4">
            <p>{consent}</p>
          </section>
          <Checkbox label={x.agree} checked={agreed} onChange={(event) => setAgreed(event.target.checked)} />
        </div>
      </Modal>
      <Modal
        open={removing !== undefined}
        onClose={() => setRemoving(undefined)}
        title={x.removeTitle}
        closeLabel={x.close}
        footer={
          <div className="flex flex-wrap justify-end gap-2">
            <Button variant="ghost" onClick={() => setRemoving(undefined)}>
              {x.cancel}
            </Button>
            <Button variant="danger" loading={busy === 'remove'} onClick={() => removing && void remove(removing)}>
              {x.remove}
            </Button>
          </div>
        }
      >
        {removing && (
          <p>
            {x.removeBody(cardName(x, named(removing)))} {usedByText(x, removing.schedules)}
          </p>
        )}
      </Modal>
    </div>
  );
}
